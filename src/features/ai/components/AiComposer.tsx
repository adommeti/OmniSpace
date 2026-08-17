import { SendHorizonal, Square } from "lucide-react";
import { useState } from "react";

import { Button } from "@/components/ui/button";
import { MAX_QUESTION_LENGTH } from "@/lib/tauri";

interface AiComposerProps {
  busy: boolean;
  /** Why the composer is unavailable, if it is. */
  disabledReason?: string;
  onAsk: (question: string) => void;
  onCancel: () => void;
}

export function AiComposer({ busy, disabledReason, onAsk, onCancel }: AiComposerProps) {
  const [value, setValue] = useState("");
  const disabled = Boolean(disabledReason);
  const tooLong = value.length > MAX_QUESTION_LENGTH;
  const canSend = !disabled && !busy && value.trim().length > 0 && !tooLong;

  const submit = () => {
    if (!canSend) return;
    onAsk(value);
    setValue("");
  };

  return (
    <form
      className="flex flex-col gap-1.5 border-t p-3"
      aria-label="Ask the AI Analyst"
      onSubmit={(event) => {
        event.preventDefault();
        submit();
      }}
    >
      <div className="flex items-end gap-2">
        <label htmlFor="ai-composer" className="sr-only">
          Question
        </label>
        <textarea
          id="ai-composer"
          rows={2}
          value={value}
          disabled={disabled}
          aria-invalid={tooLong || undefined}
          aria-describedby={tooLong ? "ai-composer-error" : undefined}
          placeholder={disabledReason ?? "Ask about this scan…"}
          onChange={(event) => setValue(event.target.value)}
          onKeyDown={(event) => {
            // Enter sends; Shift+Enter is a newline. Long questions are rare
            // here and a stray newline losing a question is worse.
            if (event.key === "Enter" && !event.shiftKey) {
              event.preventDefault();
              submit();
            }
          }}
          className="bg-background focus-visible:ring-ring/50 min-h-9 flex-1 resize-none rounded-md border px-2 py-1.5 text-sm outline-none focus-visible:ring-[3px] disabled:opacity-60"
        />
        {busy ? (
          <Button
            type="button"
            size="icon"
            variant="secondary"
            onClick={onCancel}
            aria-label="Stop"
          >
            <Square aria-hidden="true" />
          </Button>
        ) : (
          <Button type="submit" size="icon" disabled={!canSend} aria-label="Send">
            <SendHorizonal aria-hidden="true" />
          </Button>
        )}
      </div>
      {tooLong ? (
        <p id="ai-composer-error" role="alert" className="text-destructive text-xs">
          That question is {value.length.toLocaleString()} characters; the limit is{" "}
          {MAX_QUESTION_LENGTH.toLocaleString()}.
        </p>
      ) : null}
    </form>
  );
}
