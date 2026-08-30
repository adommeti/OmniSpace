import { FolderOpen, Loader2 } from "lucide-react";
import { useId, useState } from "react";

import { ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Skeleton } from "@/components/ui/skeleton";
import { usePickDestination } from "@/features/operations/hooks";
import type { OperationDefaults } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";

import { useAppSettings, useUpdateAppSettings } from "../hooks";

/** Editable mirror of `OperationDefaults`; empty string stands in for `null`. */
interface OperationsDraft {
  collisionPolicy: "skip" | "keepBoth";
  archiveFolder: string;
  copyMoveDestination: string;
}

function toDraft(defaults: OperationDefaults): OperationsDraft {
  return {
    collisionPolicy: defaults.collisionPolicy === "keepBoth" ? "keepBoth" : "skip",
    archiveFolder: defaults.archiveFolder ?? "",
    copyMoveDestination: defaults.copyMoveDestination ?? "",
  };
}

function fromDraft(draft: OperationsDraft): OperationDefaults {
  return {
    collisionPolicy: draft.collisionPolicy,
    archiveFolder: draft.archiveFolder.trim() || null,
    copyMoveDestination: draft.copyMoveDestination.trim() || null,
  };
}

/**
 * Defaults that prefill an operation prompt (spec §1 "File operations"). The
 * backend coerces Overwrite to Skip and drops relative folders; whatever it
 * returns is what the card shows next.
 */
export function OperationsCard() {
  const settings = useAppSettings();
  const update = useUpdateAppSettings();
  const pick = usePickDestination();
  const id = useId();
  // `null` = no local edits; mirror whatever the backend last returned.
  const [edits, setEdits] = useState<OperationsDraft | null>(null);
  const draft = edits ?? (settings.data ? toDraft(settings.data.operations) : null);

  const dirty =
    settings.data !== undefined &&
    draft !== null &&
    JSON.stringify(fromDraft(draft)) !== JSON.stringify(settings.data.operations);

  const save = () => {
    if (!settings.data || !draft) return;
    update.mutate(
      { ...settings.data, operations: fromDraft(draft) },
      { onSuccess: () => setEdits(null) },
    );
  };

  const choose = (field: "archiveFolder" | "copyMoveDestination") => {
    if (!draft) return;
    pick.mutate(
      { kind: "folder", startIn: draft[field].trim() || null },
      {
        onSuccess: (picked) => {
          if (picked !== null) setEdits({ ...draft, [field]: picked });
        },
      },
    );
  };

  return (
    <Card>
      <CardHeader>
        <CardTitle>File operations</CardTitle>
        <CardDescription>
          Defaults that prefill an operation. You still confirm every operation.
        </CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-4 text-sm">
        {settings.isPending && (
          <Skeleton className="h-40" aria-label="Loading file operation settings" />
        )}
        {settings.isError && (
          <ErrorState
            compact
            error={toAppError(settings.error)}
            onRetry={() => void settings.refetch()}
          />
        )}
        {draft && (
          <>
            <fieldset className="flex flex-col gap-2">
              <legend id={`${id}-collision`} className="mb-1 font-medium">
                When a file already exists
              </legend>
              <RadioGroup
                aria-labelledby={`${id}-collision`}
                value={draft.collisionPolicy}
                onValueChange={(value) =>
                  setEdits({
                    ...draft,
                    collisionPolicy: value === "keepBoth" ? "keepBoth" : "skip",
                  })
                }
              >
                <div className="flex items-center gap-2">
                  <RadioGroupItem id={`${id}-skip`} value="skip" />
                  <Label htmlFor={`${id}-skip`}>Skip it and report</Label>
                </div>
                <div className="flex items-center gap-2">
                  <RadioGroupItem id={`${id}-keep`} value="keepBoth" />
                  <Label htmlFor={`${id}-keep`}>Keep both (suffix the new one)</Label>
                </div>
              </RadioGroup>
              <p className="text-muted-foreground text-xs">
                Overwrite is never a default; it stays a per-item choice in the preview.
              </p>
            </fieldset>

            <div className="flex flex-col gap-1">
              <Label htmlFor={`${id}-archive`}>Default archive folder</Label>
              <div className="flex gap-2">
                <Input
                  id={`${id}-archive`}
                  value={draft.archiveFolder}
                  autoComplete="off"
                  placeholder="Leave empty to always ask"
                  onChange={(e) => setEdits({ ...draft, archiveFolder: e.target.value })}
                />
                <Button
                  variant="outline"
                  aria-label="Edit default archive folder"
                  disabled={pick.isPending}
                  onClick={() => choose("archiveFolder")}
                >
                  <FolderOpen aria-hidden="true" /> Edit…
                </Button>
              </div>
            </div>

            <div className="flex flex-col gap-1">
              <Label htmlFor={`${id}-copy-move`}>Default copy / move destination</Label>
              <div className="flex gap-2">
                <Input
                  id={`${id}-copy-move`}
                  value={draft.copyMoveDestination}
                  autoComplete="off"
                  placeholder="Leave empty to always ask"
                  onChange={(e) => setEdits({ ...draft, copyMoveDestination: e.target.value })}
                />
                <Button
                  variant="outline"
                  aria-label="Edit default copy / move destination"
                  disabled={pick.isPending}
                  onClick={() => choose("copyMoveDestination")}
                >
                  <FolderOpen aria-hidden="true" /> Edit…
                </Button>
              </div>
            </div>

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
                Save file operations
              </Button>
            </div>
          </>
        )}
      </CardContent>
    </Card>
  );
}
