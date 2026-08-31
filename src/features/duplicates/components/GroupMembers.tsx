import { ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Skeleton } from "@/components/ui/skeleton";
import { formatCount } from "@/lib/formatting/number";
import type { DuplicateFile, PageRequest } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";
import { useState } from "react";

import { DUPLICATE_LIMITS, useDuplicateGroupFiles } from "../hooks";
import { fileName, isSelected, type Selection } from "../selection";

/** An id built from a scan id and node id, with anything invalid in an HTML id replaced. */
function memberDomId(file: DuplicateFile): string {
  return `dup-member-${file.scanId}-${file.nodeId}`.replace(/[^A-Za-z0-9_-]/g, "-");
}

interface GroupMembersProps {
  runId: string;
  groupId: number;
  /** Members in the group, from the group row, so a full selection is recognisable. */
  memberCount: number;
  selection: Selection;
  onToggle: (file: DuplicateFile, memberCount: number) => void;
}

/**
 * Members of one group: full paths, owners and modification times so the user
 * can tell the copies apart, each with its own checkbox. Nothing is
 * preselected, there is no select-all, and nothing is marked "safe to delete"
 * — that judgement is the user's (PRD FR-805).
 */
export function GroupMembers({
  runId,
  groupId,
  memberCount,
  selection,
  onToggle,
}: GroupMembersProps) {
  const [pageIndex, setPageIndex] = useState(0);
  const page: PageRequest = {
    offset: pageIndex * DUPLICATE_LIMITS.membersPageSize,
    limit: DUPLICATE_LIMITS.membersPageSize,
  };
  const members = useDuplicateGroupFiles(runId, groupId, page);

  if (members.isPending) return <Skeleton className="h-24" />;
  if (members.isError) {
    return (
      <ErrorState
        compact
        error={toAppError(members.error)}
        title="Could not load group members"
        onRetry={() => void members.refetch()}
      />
    );
  }

  const items = members.data?.items ?? [];
  const total = members.data?.total ?? items.length;
  const pageCount = Math.max(1, Math.ceil(total / DUPLICATE_LIMITS.membersPageSize));

  return (
    <div className="flex flex-col gap-2">
      <div className="overflow-x-auto">
        <table className="w-full min-w-[36rem] text-xs">
          <caption className="sr-only">
            Files proven identical. Choose for yourself which copies to keep.
          </caption>
          <thead className="text-muted-foreground">
            <tr className="text-left">
              <th scope="col" className="w-8 py-1 pr-2 font-medium">
                <span className="sr-only">Select</span>
              </th>
              <th scope="col" className="py-1 pr-3 font-medium">
                Path
              </th>
              <th scope="col" className="py-1 pr-3 font-medium">
                Owner
              </th>
              <th scope="col" className="py-1 font-medium">
                Modified
              </th>
            </tr>
          </thead>
          <tbody>
            {items.map((file) => {
              // Members can share a basename ("Select report.pdf" x4 is
              // ambiguous), so the checkbox's accessible description points
              // at this row's full path.
              const pathId = memberDomId(file);
              return (
                <tr key={`${file.scanId}-${file.nodeId}`} className="border-t">
                  <td className="py-1 pr-2 align-middle">
                    <Checkbox
                      checked={isSelected(selection, file)}
                      onCheckedChange={() => onToggle(file, memberCount)}
                      aria-label={`Select ${fileName(file.displayPath)}`}
                      aria-describedby={pathId}
                    />
                  </td>
                  <td className="max-w-0 py-1 pr-3">
                    <span id={pathId} className="block truncate font-mono" title={file.displayPath}>
                      {file.displayPath}
                    </span>
                  </td>
                  <td className="py-1 pr-3 whitespace-nowrap">{file.ownerSid ?? "—"}</td>
                  <td className="py-1 whitespace-nowrap tabular-nums">
                    {file.modifiedAt ? new Date(file.modifiedAt).toLocaleString() : "—"}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      {pageCount > 1 && (
        <div className="flex items-center justify-end gap-1">
          <Button
            variant="outline"
            size="sm"
            className="h-7"
            disabled={pageIndex === 0}
            onClick={() => setPageIndex((i) => Math.max(0, i - 1))}
          >
            Prev
          </Button>
          <span className="text-muted-foreground min-w-[6rem] text-center text-xs tabular-nums">
            {formatCount(pageIndex + 1)} / {formatCount(pageCount)}
          </span>
          <Button
            variant="outline"
            size="sm"
            className="h-7"
            disabled={pageIndex + 1 >= pageCount}
            onClick={() => setPageIndex((i) => i + 1)}
          >
            Next
          </Button>
        </div>
      )}
    </div>
  );
}
