import { FolderOpen, Loader2, Plus, X } from "lucide-react";
import { useState } from "react";

import { ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { usePickDestination } from "@/features/operations/hooks";
import type { ShareQuarantine } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";
import { shareOf } from "@/lib/validation/paths";

import { useAppSettings, useUpdateAppSettings } from "../hooks";

/** Blank rows are noise the user added and never filled in, not a failure. */
function submittedRows(rows: ShareQuarantine[]): ShareQuarantine[] {
  return rows.filter((r) => r.share.trim() !== "" || r.root.trim() !== "");
}

/**
 * Rows the user typed that the backend did not keep verbatim — either the
 * share/root didn't normalise to a valid same-share pair, or a later row with
 * the same share (backend's `share_of`) collapsed this one (last root wins).
 */
function droppedCount(submitted: ShareQuarantine[], saved: ShareQuarantine[]): number {
  return submitted.filter((row) => {
    const share = shareOf(row.share.trim());
    return !(share !== null && saved.some((s) => s.share === share && s.root === row.root.trim()));
  }).length;
}

/**
 * Per-share quarantine roots (spec §1 "SMB quarantine", PRD FR-905). The
 * backend normalises shares and drops rows whose folder is not on the share;
 * after a save the card shows the stored rows and one status line for the
 * rest.
 */
export function SmbQuarantineCard() {
  const settings = useAppSettings();
  const update = useUpdateAppSettings();
  const pick = usePickDestination();
  // `null` = no local edits; mirror whatever the backend last returned.
  const [edits, setEdits] = useState<ShareQuarantine[] | null>(null);
  const [dropped, setDropped] = useState(0);
  const rows = edits ?? settings.data?.smbQuarantine.shares ?? null;

  const dirty =
    settings.data !== undefined &&
    rows !== null &&
    JSON.stringify(submittedRows(rows)) !== JSON.stringify(settings.data.smbQuarantine.shares);

  // Any further edit invalidates the last save's dropped-count report.
  const applyEdits = (next: ShareQuarantine[]) => {
    setEdits(next);
    setDropped(0);
  };

  const setRow = (index: number, patch: Partial<ShareQuarantine>) => {
    if (!rows) return;
    applyEdits(rows.map((row, i) => (i === index ? { ...row, ...patch } : row)));
  };

  const save = () => {
    if (!settings.data || !rows) return;
    const submitted = submittedRows(rows);
    update.mutate(
      { ...settings.data, smbQuarantine: { shares: submitted } },
      {
        onSuccess: (saved) => {
          setEdits(null);
          setDropped(droppedCount(submitted, saved.smbQuarantine.shares));
        },
      },
    );
  };

  const choose = (index: number) => {
    if (!rows) return;
    const current = rows[index];
    if (!current) return;
    pick.mutate(
      { kind: "folder", startIn: current.root.trim() || null },
      {
        onSuccess: (picked) => {
          if (picked !== null) setRow(index, { root: picked });
        },
      },
    );
  };

  return (
    <Card>
      <CardHeader>
        <CardTitle>SMB quarantine</CardTitle>
        <CardDescription>
          Quarantined files stay on the same share. Shares without an entry are suggested{" "}
          <code>\\server\share\.omnispace-quarantine</code> and confirmed per run.
        </CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-4 text-sm">
        {settings.isPending && (
          <Skeleton className="h-40" aria-label="Loading SMB quarantine settings" />
        )}
        {settings.isError && (
          <ErrorState
            compact
            error={toAppError(settings.error)}
            onRetry={() => void settings.refetch()}
          />
        )}
        {rows && (
          <>
            <div className="overflow-x-auto">
              <table className="w-full text-sm">
                <thead>
                  <tr className="text-muted-foreground text-left text-xs">
                    <th scope="col" className="pr-2 pb-1 font-medium">
                      Share
                    </th>
                    <th scope="col" className="pr-2 pb-1 font-medium">
                      Quarantine folder
                    </th>
                    <th scope="col" className="pb-1">
                      <span className="sr-only">Remove</span>
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {rows.length === 0 && (
                    <tr>
                      <td colSpan={3} className="text-muted-foreground py-2 text-xs">
                        No shares configured.
                      </td>
                    </tr>
                  )}
                  {rows.map((row, index) => (
                    <tr key={index}>
                      <td className="py-1 pr-2">
                        <Input
                          aria-label={`Share ${index + 1}`}
                          value={row.share}
                          autoComplete="off"
                          placeholder="\\server\share"
                          onChange={(e) => setRow(index, { share: e.target.value })}
                        />
                      </td>
                      <td className="py-1 pr-2">
                        <div className="flex gap-2">
                          <Input
                            aria-label={`Quarantine folder ${index + 1}`}
                            value={row.root}
                            autoComplete="off"
                            placeholder="\\server\share\.omnispace-quarantine"
                            onChange={(e) => setRow(index, { root: e.target.value })}
                          />
                          <Button
                            variant="outline"
                            aria-label={`Edit quarantine folder ${index + 1}`}
                            disabled={pick.isPending}
                            onClick={() => choose(index)}
                          >
                            <FolderOpen aria-hidden="true" /> Edit…
                          </Button>
                        </div>
                      </td>
                      <td className="py-1">
                        <Button
                          variant="ghost"
                          size="icon"
                          aria-label={`Remove share ${index + 1}`}
                          onClick={() => applyEdits(rows.filter((_, i) => i !== index))}
                        >
                          <X aria-hidden="true" />
                        </Button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            <div>
              <Button
                variant="outline"
                size="sm"
                onClick={() => applyEdits([...rows, { share: "", root: "" }])}
              >
                <Plus aria-hidden="true" /> Add share
              </Button>
            </div>

            <p role="status" className="text-warning-foreground dark:text-warning text-xs">
              {dropped === 0
                ? ""
                : dropped === 1
                  ? "1 entry was not saved: folder not on the share, or a duplicate share"
                  : `${dropped} entries were not saved: folder not on the share, or a duplicate share`}
            </p>
            {pick.isError && <ErrorState compact error={toAppError(pick.error)} />}
            {update.isError && (
              <ErrorState compact error={toAppError(update.error)} onRetry={save} />
            )}
            <div className="flex items-center justify-end gap-2">
              <span className="text-muted-foreground text-xs" role="status">
                {update.isSuccess && !dirty ? "Saved" : dirty ? "Unsaved changes" : ""}
              </span>
              <Button onClick={save} disabled={!dirty || update.isPending}>
                {update.isPending && <Loader2 className="animate-spin" aria-hidden="true" />}
                Save SMB quarantine
              </Button>
            </div>
          </>
        )}
      </CardContent>
    </Card>
  );
}
