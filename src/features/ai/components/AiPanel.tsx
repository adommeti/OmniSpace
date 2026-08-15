import { Lock, SendHorizonal } from "lucide-react";

import { StatusBadge } from "@/components/status-badge";
import { Button } from "@/components/ui/button";

const STARTER_QUESTIONS = [
  "What is consuming the most allocated space here?",
  "Which owners have the most data older than one year?",
  "Summarize the duplicate profile.",
  "Show the largest stale files.",
];

interface AiPanelProps {
  /** Current scan context shown in the header; undefined when none is selected. */
  scanName?: string;
  scopePath?: string;
}

/**
 * AI Analyst panel shell (UX_SPEC.md §11). Phase 01 renders header, privacy
 * indicator, starter questions and a disabled composer; the conversation
 * arrives with the AI phase. AI never renders destructive actions.
 */
export function AiPanel({ scanName, scopePath }: AiPanelProps) {
  return (
    <div className="flex h-full flex-col">
      <div className="flex flex-col gap-2 border-b p-3 text-xs">
        <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1">
          <dt className="text-muted-foreground">Provider</dt>
          <dd>
            <StatusBadge tone="neutral">Not configured</StatusBadge>
          </dd>
          <dt className="text-muted-foreground">Scan</dt>
          <dd className="truncate">{scanName ?? "No scan selected"}</dd>
          <dt className="text-muted-foreground">Scope</dt>
          <dd className="truncate font-mono">{scopePath ?? "—"}</dd>
        </dl>
        <p className="text-muted-foreground flex items-center gap-1.5">
          <Lock className="size-3" aria-hidden="true" />
          Read-only. Metadata may be sent to the provider; file contents never leave this machine.
        </p>
      </div>

      <div className="flex-1 overflow-auto p-3">
        <p className="text-muted-foreground mb-2 text-xs font-medium">Starter questions</p>
        <ul className="flex flex-col gap-1.5">
          {STARTER_QUESTIONS.map((q) => (
            <li key={q}>
              <Button
                variant="outline"
                size="sm"
                className="h-auto w-full justify-start py-1.5 text-left whitespace-normal"
                disabled
              >
                {q}
              </Button>
            </li>
          ))}
        </ul>
      </div>

      <form
        className="flex items-end gap-2 border-t p-3"
        onSubmit={(e) => e.preventDefault()}
        aria-label="Ask the AI Analyst"
      >
        <label htmlFor="ai-composer" className="sr-only">
          Question
        </label>
        <textarea
          id="ai-composer"
          rows={2}
          disabled
          placeholder="Configure a provider in Settings to ask questions."
          className="bg-background focus-visible:ring-ring/50 min-h-9 flex-1 resize-none rounded-md border px-2 py-1.5 text-sm outline-none focus-visible:ring-[3px] disabled:opacity-60"
        />
        <Button type="submit" size="icon" disabled aria-label="Send">
          <SendHorizonal aria-hidden="true" />
        </Button>
      </form>
    </div>
  );
}
