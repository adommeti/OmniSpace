import { ConfirmDialog } from "@/components/confirm-dialog";

interface AiDisclosureDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onAccept: () => void;
  providerHost: string;
}

/**
 * First-use privacy disclosure (PRD FR-1105).
 *
 * The wording follows the register UX_SPEC §13 already uses for export
 * snapshots — name what leaves, name what does not — because these are the same
 * promise made about two different features, and someone who reads both should
 * not have to work out whether they mean the same thing.
 *
 * Content hashes are not named because the analyst does not send them: the
 * duplicate tools return group sizes and counts, not digests (ADR-014
 * decision 8).
 */
export function AiDisclosureDialog({
  open,
  onOpenChange,
  onAccept,
  providerHost,
}: AiDisclosureDialogProps) {
  return (
    <ConfirmDialog
      open={open}
      onOpenChange={onOpenChange}
      title="Before you ask a question"
      severity="warning"
      confirmLabel="I understand"
      cancelLabel="Not now"
      onConfirm={onAccept}
      description={
        <>
          Questions are answered by a model running at <strong>{providerHost}</strong>, not on this
          machine.
        </>
      }
    >
      <div className="space-y-3 text-sm">
        <div>
          <p className="font-medium">What is sent</p>
          <ul className="text-muted-foreground mt-1 list-disc space-y-0.5 pl-5">
            <li>Your question, and the answers already in this conversation.</li>
            <li>Full file and folder names and paths from the scan.</li>
            <li>Sizes, dates, owner names and SIDs, and scan error messages.</li>
          </ul>
        </div>
        <div>
          <p className="font-medium">What is never sent</p>
          <ul className="text-muted-foreground mt-1 list-disc space-y-0.5 pl-5">
            <li>The contents of any file. Nothing is ever opened or read.</li>
            <li>Your API key, which stays in this machine&rsquo;s credential store.</li>
          </ul>
        </div>
        <p className="text-muted-foreground">
          The analyst can only read the scan index. It has no way to delete, move, rename or change
          anything, and turning it off in Settings stops all of this.
        </p>
      </div>
    </ConfirmDialog>
  );
}
