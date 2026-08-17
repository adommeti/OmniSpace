import { Bot, PanelRightClose, PanelRightOpen } from "lucide-react";
import { useState } from "react";

import type { AppRoute } from "@/app/routes";
import { EmptyState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { NativeSelect } from "@/components/ui/native-select";
import { StatusBadge } from "@/components/status-badge";
import { useScans } from "@/features/scans/hooks";
import { cn } from "@/lib/utils";

import { AiComposer } from "./components/AiComposer";
import { AiConversation } from "./components/AiConversation";
import { AiDisclosureDialog } from "./components/AiDisclosure";
import { AiContextDrawer } from "./components/AiContextDrawer";
import { useAiDisclosure } from "./disclosure";
import { useAiConversation, useAnalystAvailability } from "./hooks";

interface AiPageProps {
  /** Scan preselected by the caller (e.g. arriving from a scan workspace). */
  scanId?: string;
  onNavigate?: (route: AppRoute) => void;
}

/**
 * The AI Analyst workspace (UX_SPEC §11: "global nav workspace"). Same
 * conversation as the drawer, given room, plus a context drawer showing what
 * the current answer was actually built from.
 */
export function AiPage({ scanId: initialScanId, onNavigate }: AiPageProps) {
  const { data: scans, isPending, isError } = useScans();
  const [selected, setSelected] = useState<string | undefined>(initialScanId);
  const [contextOpen, setContextOpen] = useState(true);

  const scanId = selected ?? initialScanId ?? scans?.[0]?.scanId;
  const scan = scans?.find((s) => s.scanId === scanId);

  const { status, disabledReason, providerHost } = useAnalystAvailability(scanId);
  const conversation = useAiConversation({ scanId });
  const disclosure = useAiDisclosure();
  const [disclosureOpen, setDisclosureOpen] = useState(false);
  const [pendingQuestion, setPendingQuestion] = useState<string | null>(null);

  const ask = (question: string) => {
    if (!disclosure.accepted) {
      setPendingQuestion(question);
      setDisclosureOpen(true);
      return;
    }
    conversation.ask(question);
  };

  const lastAnswer = [...conversation.messages].reverse().find((m) => m.role === "assistant");

  if (isPending) {
    return <EmptyState icon={Bot} title="Loading scans…" />;
  }
  if (isError) {
    return (
      <EmptyState
        icon={Bot}
        title="Scans could not be loaded"
        description="The analyst answers from indexed scans, so it needs the scan list first."
      />
    );
  }
  if (!scans || scans.length === 0) {
    return (
      <EmptyState
        icon={Bot}
        title="Nothing scanned yet"
        description="The analyst answers from scan data. Run a scan and it will have something to read."
      />
    );
  }

  return (
    <div className="flex h-full min-h-0 flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <label htmlFor="ai-scan" className="text-muted-foreground text-xs">
          Scan
        </label>
        <NativeSelect
          id="ai-scan"
          className="max-w-72"
          value={scanId ?? ""}
          onChange={(event) => setSelected(event.target.value)}
        >
          {scans.map((option) => (
            <option key={option.scanId} value={option.scanId}>
              {option.displayName}
            </option>
          ))}
        </NativeSelect>
        {status?.enabled && status.configured ? (
          <StatusBadge tone="success">{status.model}</StatusBadge>
        ) : (
          <StatusBadge tone="neutral">
            {status?.configured ? "Switched off" : "Not configured"}
          </StatusBadge>
        )}
        <div className="flex-1" />
        {conversation.messages.length > 0 ? (
          <Button variant="ghost" size="sm" onClick={conversation.clear}>
            Clear conversation
          </Button>
        ) : null}
        <Button
          variant={contextOpen ? "secondary" : "ghost"}
          size="sm"
          aria-pressed={contextOpen}
          aria-controls="ai-context-drawer"
          onClick={() => setContextOpen((open) => !open)}
        >
          {contextOpen ? (
            <PanelRightClose aria-hidden="true" />
          ) : (
            <PanelRightOpen aria-hidden="true" />
          )}
          <span className="hidden sm:inline">Context</span>
        </Button>
      </div>

      <div className="flex min-h-0 flex-1 gap-3">
        <div className="bg-card flex min-h-0 min-w-0 flex-1 flex-col rounded-lg border">
          <AiConversation
            messages={conversation.messages}
            busy={conversation.busy}
            onAsk={disabledReason ? undefined : ask}
            onNavigate={onNavigate}
            className="px-4"
          />
          <AiComposer
            busy={conversation.busy}
            disabledReason={disabledReason}
            onAsk={ask}
            onCancel={conversation.cancel}
          />
        </div>

        <aside
          id="ai-context-drawer"
          aria-label="Answer context"
          className={cn(
            "bg-card min-h-0 w-80 shrink-0 overflow-auto rounded-lg border xl:w-96",
            !contextOpen && "hidden",
          )}
        >
          <AiContextDrawer scan={scan} tools={lastAnswer?.tools ?? []} onNavigate={onNavigate} />
        </aside>
      </div>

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
