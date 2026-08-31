import { ChevronDown, ChevronRight, Files } from "lucide-react";
import { useState } from "react";

import { EmptyState, ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatCount } from "@/lib/formatting/number";
import type { DuplicateFile, DuplicateGroup, PageRequest } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";

import { DUPLICATE_LIMITS, useDuplicateGroups } from "../hooks";
import { isFullySelected, selectedInGroup, type Selection } from "../selection";
import { GroupMembers } from "./GroupMembers";

interface GroupsViewProps {
  runId: string;
  /** Results only settle once the analysis has finished. */
  ready: boolean;
  selection: Selection;
  onToggleMember: (file: DuplicateFile, memberCount: number) => void;
}

/**
 * Confirmed groups, largest recoverable first, one page at a time. Members are
 * fetched only for the group the user opens.
 */
export function GroupsView({ runId, ready, selection, onToggleMember }: GroupsViewProps) {
  const [pageIndex, setPageIndex] = useState(0);
  const [openGroup, setOpenGroup] = useState<number | null>(null);
  const page: PageRequest = {
    offset: pageIndex * DUPLICATE_LIMITS.groupsPageSize,
    limit: DUPLICATE_LIMITS.groupsPageSize,
  };
  const groups = useDuplicateGroups(runId, page, ready);

  if (!ready) {
    return (
      <EmptyState
        icon={Files}
        title="Groups appear when the analysis finishes"
        description="A group is only confirmed once every one of its members has been hashed."
      />
    );
  }
  if (groups.isPending) return <Skeleton className="h-48" />;
  if (groups.isError) {
    return (
      <ErrorState
        error={toAppError(groups.error)}
        title="Could not load duplicate groups"
        onRetry={() => void groups.refetch()}
      />
    );
  }

  const items = groups.data?.items ?? [];
  const total = groups.data?.total ?? items.length;
  if (items.length === 0) {
    return (
      <EmptyState
        icon={Files}
        title="No duplicates confirmed"
        description="Files that merely share a size are not duplicates; every group here was proven by content."
      />
    );
  }
  const pageCount = Math.max(1, Math.ceil(total / DUPLICATE_LIMITS.groupsPageSize));

  return (
    <section aria-labelledby="dup-groups" className="flex flex-col gap-2">
      <h3 id="dup-groups" className="text-sm font-semibold">
        Confirmed groups{" "}
        <span className="text-muted-foreground font-normal">{formatCount(total)}</span>
      </h3>
      <ul className="divide-border divide-y rounded-lg border">
        {items.map((group) => (
          <GroupRow
            key={group.groupId}
            runId={runId}
            group={group}
            open={openGroup === group.groupId}
            onToggle={() =>
              setOpenGroup((current) => (current === group.groupId ? null : group.groupId))
            }
            selected={selectedInGroup(selection, group.groupId)}
            allCopies={isFullySelected(selection, group.groupId)}
            selection={selection}
            onToggleMember={onToggleMember}
          />
        ))}
      </ul>
      {pageCount > 1 && (
        <div className="flex items-center justify-end gap-1 text-xs">
          <Button
            variant="outline"
            size="sm"
            className="h-8"
            disabled={pageIndex === 0}
            onClick={() => setPageIndex((i) => Math.max(0, i - 1))}
          >
            Prev
          </Button>
          <span className="text-muted-foreground min-w-[7rem] text-center tabular-nums">
            Page {formatCount(pageIndex + 1)} of {formatCount(pageCount)}
          </span>
          <Button
            variant="outline"
            size="sm"
            className="h-8"
            disabled={pageIndex + 1 >= pageCount}
            onClick={() => setPageIndex((i) => i + 1)}
          >
            Next
          </Button>
        </div>
      )}
    </section>
  );
}

function GroupRow({
  runId,
  group,
  open,
  onToggle,
  selected,
  allCopies,
  selection,
  onToggleMember,
}: {
  runId: string;
  group: DuplicateGroup;
  open: boolean;
  onToggle: () => void;
  selected: number;
  allCopies: boolean;
  selection: Selection;
  onToggleMember: (file: DuplicateFile, memberCount: number) => void;
}) {
  const panelId = `dup-group-${group.groupId}`;
  const noteId = `dup-group-${group.groupId}-note`;
  return (
    <li>
      <button
        type="button"
        onClick={onToggle}
        aria-expanded={open}
        aria-controls={panelId}
        aria-describedby={allCopies ? noteId : undefined}
        className="hover:bg-accent flex w-full items-center gap-2 px-3 py-2 text-left text-sm"
      >
        {open ? (
          <ChevronDown aria-hidden="true" className="size-4 shrink-0" />
        ) : (
          <ChevronRight aria-hidden="true" className="size-4 shrink-0" />
        )}
        <span className="min-w-0 flex-1">
          <span className="font-medium">
            {formatCount(group.memberCount)} identical files · {formatBytes(group.size)} each
          </span>
          <span className="text-muted-foreground block truncate font-mono text-[11px]">
            {group.contentHash.slice(0, 16)}…{group.verified && " · byte-verified"}
          </span>
        </span>
        {selected > 0 && (
          <span className="bg-secondary text-secondary-foreground shrink-0 rounded-full px-2 py-0.5 text-xs tabular-nums">
            {formatCount(selected)} of {formatCount(group.memberCount)} selected
          </span>
        )}
        <span className="shrink-0 text-right text-xs tabular-nums">
          <span className="block font-medium">{formatBytes(group.redundantBytes)}</span>
          <span className="text-muted-foreground block">recoverable</span>
        </span>
      </button>
      {allCopies && (
        <p
          id={noteId}
          role="note"
          className="text-warning-foreground dark:text-warning px-3 pb-2 text-xs"
        >
          Every copy in this group is selected. If this operation removes files, nothing of this
          file stays where it is.
        </p>
      )}
      {open && (
        <div id={panelId} className="border-t px-3 py-2">
          <GroupMembers
            runId={runId}
            groupId={group.groupId}
            memberCount={group.memberCount}
            selection={selection}
            onToggle={onToggleMember}
          />
        </div>
      )}
    </li>
  );
}
