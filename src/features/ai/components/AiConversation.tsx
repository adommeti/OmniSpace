import { AlertTriangle, Bot, Loader2, User } from "lucide-react";
import { useEffect, useRef } from "react";

import type { AppRoute } from "@/app/routes";
import { EmptyState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

import type { AiMessage } from "../hooks";
import { STARTER_QUESTIONS } from "../starter-questions";
import { ToolChips } from "./ToolChips";

interface AiConversationProps {
  messages: AiMessage[];
  busy: boolean;
  /** Absent when no scan is open; starter questions are then disabled. */
  onAsk?: (question: string) => void;
  onNavigate?: (route: AppRoute) => void;
  className?: string;
}

export function AiConversation({
  messages,
  busy,
  onAsk,
  onNavigate,
  className,
}: AiConversationProps) {
  const endRef = useRef<HTMLDivElement>(null);

  // Follow the stream. `auto` rather than `smooth`: a token-rate smooth scroll
  // is motion for its own sake, and UX_SPEC §15 asks for restraint.
  useEffect(() => {
    endRef.current?.scrollIntoView({ block: "end", behavior: "auto" });
  }, [messages]);

  if (messages.length === 0) {
    return (
      <div className={cn("flex-1 overflow-auto p-3", className)}>
        <EmptyState
          icon={Bot}
          compact
          title="Ask about this scan"
          description="Answers come from the indexed scan data, not from the files themselves."
        />
        <p className="text-muted-foreground mt-4 mb-2 text-xs font-medium">Starter questions</p>
        <ul className="flex flex-col gap-1.5">
          {STARTER_QUESTIONS.map((question) => (
            <li key={question}>
              <Button
                variant="outline"
                size="sm"
                className="h-auto w-full justify-start py-1.5 text-left whitespace-normal"
                disabled={!onAsk || busy}
                onClick={() => onAsk?.(question)}
              >
                {question}
              </Button>
            </li>
          ))}
        </ul>
      </div>
    );
  }

  return (
    <div className={cn("flex-1 overflow-auto p-3", className)}>
      <ol className="flex flex-col gap-4">
        {messages.map((message) => (
          <li key={message.id} className="flex gap-2">
            <span
              className={cn(
                "mt-0.5 flex size-6 shrink-0 items-center justify-center rounded-md border",
                message.role === "user" ? "bg-muted" : "bg-background",
              )}
              aria-hidden="true"
            >
              {message.role === "user" ? (
                <User className="size-3.5" />
              ) : (
                <Bot className="size-3.5" />
              )}
            </span>
            <div className="min-w-0 flex-1">
              <span className="sr-only">{message.role === "user" ? "You asked" : "Analyst"}:</span>
              <MessageBody message={message} onNavigate={onNavigate} />
            </div>
          </li>
        ))}
      </ol>
      <div ref={endRef} />
    </div>
  );
}

function MessageBody({
  message,
  onNavigate,
}: {
  message: AiMessage;
  onNavigate?: (route: AppRoute) => void;
}) {
  if (message.error) {
    return (
      <p className="text-destructive flex items-start gap-1.5 text-sm">
        <AlertTriangle className="mt-0.5 size-3.5 shrink-0" aria-hidden="true" />
        <span>
          {message.error.message}
          {message.error.details ? (
            <span className="text-muted-foreground block text-xs">{message.error.details}</span>
          ) : null}
        </span>
      </p>
    );
  }

  const streaming = message.pending && message.content.length === 0;
  return (
    <>
      {streaming ? (
        <p className="text-muted-foreground flex items-center gap-1.5 text-sm">
          <Loader2
            className="size-3.5 animate-spin motion-reduce:animate-none"
            aria-hidden="true"
          />
          Reading the scan…
        </p>
      ) : (
        <p
          className="text-sm whitespace-pre-wrap"
          // Streamed text is announced once it settles rather than per token,
          // so a screen reader is not read a word at a time (UX_SPEC §16).
          aria-live={message.pending ? "off" : "polite"}
        >
          {message.content}
        </p>
      )}
      <ToolChips tools={message.tools} onNavigate={onNavigate} />
      {message.evidenceTruncated ? (
        <p className="text-muted-foreground mt-2 text-xs">
          This answer used as much of the scan as one question allows; there may be more to find.
        </p>
      ) : null}
    </>
  );
}
