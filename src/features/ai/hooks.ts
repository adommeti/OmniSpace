import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";

import { useAiStatus } from "@/features/settings/hooks";
import { useBackend } from "@/lib/backend";
import type { AiChatTurn, AiEvent, AiStatus, AppError, ToolInvocation } from "@/lib/tauri";
import {
  AppErrorException,
  isAppError,
  MAX_HISTORY_TURN_LENGTH,
  MAX_HISTORY_TURNS,
} from "@/lib/tauri";

/** One turn as the conversation view renders it. */
export interface AiMessage {
  id: string;
  role: "user" | "assistant";
  content: string;
  /** Tools serviced while producing this turn, in the order they ran. */
  tools: ToolInvocation[];
  /** The backend answered from partial evidence (round or byte ceiling). */
  evidenceTruncated?: boolean;
  /** The turn failed; `content` is empty and this is what to show instead. */
  error?: AppError;
  /** Still streaming. */
  pending?: boolean;
}

export interface AiConversationState {
  messages: AiMessage[];
  /** A question is in flight. */
  busy: boolean;
  ask: (question: string) => void;
  cancel: () => void;
  clear: () => void;
}

let requestCounter = 0;
function nextRequestId(): string {
  requestCounter += 1;
  return `ai-${Date.now().toString(36)}-${requestCounter}`;
}

function toError(raw: unknown): AppError {
  if (raw instanceof AppErrorException) return raw.error;
  if (isAppError(raw)) return raw;
  return {
    code: "AI_REQUEST_FAILED",
    category: "ai",
    message: raw instanceof Error ? raw.message : "The question could not be answered.",
    retryable: false,
  };
}

/**
 * The prior turns to replay: what the user and the assistant said, newest
 * `MAX_HISTORY_TURNS` only, each cut to `MAX_HISTORY_TURN_LENGTH` code points.
 * Tool results are not replayed from here — the backend owns them — and the
 * limits match `commands::ai::chat`, so a long earlier answer can never make
 * the backend refuse the next question.
 */
export function buildHistory(messages: AiMessage[]): AiChatTurn[] {
  return messages
    .filter((m) => !m.error && m.content.length > 0)
    .slice(-MAX_HISTORY_TURNS)
    .map((m) => ({
      role: m.role,
      content: Array.from(m.content).slice(0, MAX_HISTORY_TURN_LENGTH).join(""),
    }));
}

/**
 * Holds one conversation and streams answers into it.
 *
 * Events are matched on `requestId`: a second question started before the first
 * finishes must not have its deltas appended to the wrong turn, and a cancelled
 * request's late events must land nowhere.
 */
export function useAiConversation(context: {
  scanId?: string;
  scopePath?: string;
}): AiConversationState {
  const backend = useBackend();
  const [messages, setMessages] = useState<AiMessage[]>([]);
  const [busy, setBusy] = useState(false);
  /** The request whose events we are currently accepting. */
  const activeRequest = useRef<string | null>(null);

  useEffect(() => {
    const unsubscribe = backend.onAiEvent((event: AiEvent) => {
      if (event.requestId !== activeRequest.current) return;
      setMessages((prev) => {
        const index = prev.findIndex((m) => m.id === event.requestId);
        if (index === -1) return prev;
        const current = prev[index]!;
        const next = [...prev];
        switch (event.kind) {
          case "delta":
            next[index] = { ...current, content: current.content + (event.text ?? "") };
            return next;
          case "tool":
            if (!event.tool) return prev;
            next[index] = { ...current, tools: [...current.tools, event.tool] };
            return next;
          case "completed":
            next[index] = {
              ...current,
              // The completed event carries the assembled answer, which is the
              // authority: a dropped delta must not leave a hole in the text.
              content: event.answer?.content ?? current.content,
              tools: event.answer?.toolInvocations ?? current.tools,
              evidenceTruncated: event.answer?.evidenceTruncated,
              pending: false,
            };
            return next;
          case "failed":
            next[index] = { ...current, error: event.error, pending: false };
            return next;
          default:
            return prev;
        }
      });
    });
    return unsubscribe;
  }, [backend]);

  const ask = useCallback(
    (question: string) => {
      const trimmed = question.trim();
      if (!trimmed || busy) return;
      const requestId = nextRequestId();

      const history = buildHistory(messages);

      activeRequest.current = requestId;
      setBusy(true);
      setMessages((prev) => [
        ...prev,
        { id: `${requestId}-q`, role: "user", content: trimmed, tools: [] },
        { id: requestId, role: "assistant", content: "", tools: [], pending: true },
      ]);

      void backend
        .sendAiChat({
          requestId,
          question: trimmed,
          scanId: context.scanId,
          scopePath: context.scopePath,
          history,
        })
        .catch((raw: unknown) => {
          if (activeRequest.current !== requestId) return;
          const error = toError(raw);
          setMessages((prev) =>
            prev.map((m) => (m.id === requestId ? { ...m, error, pending: false } : m)),
          );
        })
        .finally(() => {
          if (activeRequest.current === requestId) {
            activeRequest.current = null;
            setBusy(false);
          }
        });
    },
    [backend, busy, context.scanId, context.scopePath, messages],
  );

  const cancel = useCallback(() => {
    const requestId = activeRequest.current;
    if (!requestId) return;
    void backend.cancelAiRequest();
    // Stop accepting this request's events immediately: the backend stops
    // while waiting for the provider or at the next streamed frame, and
    // anything still in flight belongs to a turn the user has already
    // abandoned.
    activeRequest.current = null;
    setBusy(false);
    setMessages((prev) =>
      prev.map((m) =>
        m.id === requestId
          ? {
              ...m,
              pending: false,
              error: m.content
                ? undefined
                : {
                    code: "AI_CANCELLED",
                    category: "ai",
                    message: "Cancelled.",
                    retryable: false,
                  },
            }
          : m,
      ),
    );
  }, [backend]);

  const clear = useCallback(() => {
    activeRequest.current = null;
    setBusy(false);
    setMessages([]);
  }, []);

  return useMemo(
    () => ({ messages, busy, ask, cancel, clear }),
    [messages, busy, ask, cancel, clear],
  );
}

export interface AnalystAvailability {
  status?: AiStatus;
  /** Why questions cannot be asked right now, in the order worth fixing. */
  disabledReason?: string;
  /** The provider host, for the disclosure. */
  providerHost: string;
}

/**
 * Whether the analyst can answer, and if not, the one thing to do about it.
 *
 * Ordered by what the user has to fix first: a key, then the switch, then a
 * scan. Reporting "no scan selected" to someone who has not configured a
 * provider sends them to the wrong place.
 */
export function useAnalystAvailability(scanId?: string): AnalystAvailability {
  const { data: status, isPending } = useAiStatus();
  let providerHost = "the provider";
  if (status?.baseUrl) {
    try {
      providerHost = new URL(status.baseUrl).host;
    } catch {
      providerHost = status.baseUrl;
    }
  }

  let disabledReason: string | undefined;
  if (isPending || !status) {
    disabledReason = "Checking the provider…";
  } else if (!status.configured) {
    disabledReason = "Add a Synthetic API key in Settings to ask questions.";
  } else if (!status.enabled) {
    disabledReason = "Turn the AI analyst on in Settings to ask questions.";
  } else if (!scanId) {
    disabledReason = "Open a scan to ask questions about it.";
  }
  return { status, disabledReason, providerHost };
}

/**
 * Display path of the folder the workspace has scoped to, so the analyst knows
 * what "here" means. Resolved through `getNodeAncestry`, a bounded primary-key
 * walk (ADR-007 decision 2) — no new query surface for one label.
 */
export function useScopePath(scanId?: string, scopeId?: number): string | undefined {
  const backend = useBackend();
  const { data } = useQuery({
    queryKey: ["ai", "scopePath", scanId, scopeId],
    enabled: Boolean(scanId) && typeof scopeId === "number",
    queryFn: () => backend.getNodeAncestry({ scanId: scanId!, nodeId: scopeId! }),
  });
  return data?.at(-1)?.node.displayPath;
}
