import { Lock } from "lucide-react";
import { useState } from "react";

import type { AppRoute } from "@/app/routes";
import { StatusBadge } from "@/components/status-badge";
import { Button } from "@/components/ui/button";

import { useAiDisclosure } from "../disclosure";
import { useAiConversation, useAnalystAvailability } from "../hooks";
import { AiComposer } from "./AiComposer";
import { AiConversation } from "./AiConversation";
import { AiDisclosureDialog } from "./AiDisclosure";

export interface AiPanelProps {
  /** Scan the workspace has open; questions are scoped to it. */
  scanId?: string;
  /** Name shown in the header; undefined when no scan is selected. */
  scanName?: string;
  /** Folder within the scan the workspace has scoped to. */
  scopePath?: string;
  /** Navigate from a tool chip to the view it describes. */
  onNavigate?: (route: AppRoute) => void;
}

/**
 * AI Analyst panel (UX_SPEC §11). Header carries provider, scan, scope and the
 * privacy indicator; the body is the conversation; the composer is at the
 * bottom. The same component backs the docked panel and the slide-over sheet.
 *
 * No destructive action is rendered here, ever (UX_SPEC §11). There is nothing
 * to render: the backend exposes no tool that could do one.
 */
export function AiPanel({ scanId, scanName, scopePath, onNavigate }: AiPanelProps) {
  const { status, disabledReason, providerHost } = useAnalystAvailability(scanId);
  const conversation = useAiConversation({ scanId, scopePath });
  const disclosure = useAiDisclosure();
  const [disclosureOpen, setDisclosureOpen] = useState(false);
  const [pendingQuestion, setPendingQuestion] = useState<string | null>(null);

  // The disclosure gates the first question, not the panel: someone reading
  // what the analyst is has not yet sent anything anywhere.
  const ask = (question: string) => {
    if (!disclosure.accepted) {
      setPendingQuestion(question);
      setDisclosureOpen(true);
      return;
    }
    conversation.ask(question);
  };

  const providerBadge = !status ? (
    <StatusBadge tone="neutral">Checking…</StatusBadge>
  ) : !status.configured ? (
    <StatusBadge tone="neutral">Not configured</StatusBadge>
  ) : !status.enabled ? (
    <StatusBadge tone="warning">Switched off</StatusBadge>
  ) : (
    <StatusBadge tone="success">{status.model}</StatusBadge>
  );

  return (
    <div className="flex h-full flex-col">
      <div className="flex flex-col gap-2 border-b p-3 text-xs">
        <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1">
          <dt className="text-muted-foreground">Provider</dt>
          <dd className="min-w-0 truncate">{providerBadge}</dd>
          <dt className="text-muted-foreground">Scan</dt>
          <dd className="truncate">{scanName ?? "No scan selected"}</dd>
          <dt className="text-muted-foreground">Scope</dt>
          <dd className="truncate font-mono">{scopePath ?? "—"}</dd>
        </dl>
        <div className="flex items-center justify-between gap-2">
          <p className="text-muted-foreground flex min-w-0 items-center gap-1.5">
            <Lock className="size-3 shrink-0" aria-hidden="true" />
            <span className="truncate">
              Read-only. Metadata may be sent to the provider; file contents never leave this
              machine.
            </span>
          </p>
          {conversation.messages.length > 0 ? (
            <Button
              variant="ghost"
              size="sm"
              className="h-6 shrink-0 px-2 text-xs"
              onClick={conversation.clear}
            >
              Clear
            </Button>
          ) : null}
        </div>
      </div>

      <AiConversation
        messages={conversation.messages}
        busy={conversation.busy}
        onAsk={disabledReason ? undefined : ask}
        onNavigate={onNavigate}
      />

      <AiComposer
        busy={conversation.busy}
        disabledReason={disabledReason}
        onAsk={ask}
        onCancel={conversation.cancel}
      />

      <AiDisclosureDialog
        open={disclosureOpen}
        onOpenChange={(open) => {
          setDisclosureOpen(open);
          if (!open) setPendingQuestion(null);
        }}
        providerHost={providerHost}
        onAccept={() => {
          disclosure.accept();
          setDisclosureOpen(false);
          if (pendingQuestion) conversation.ask(pendingQuestion);
          setPendingQuestion(null);
        }}
      />
    </div>
  );
}
