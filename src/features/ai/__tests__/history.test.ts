import { describe, expect, it } from "vitest";

import { MAX_HISTORY_TURN_LENGTH, MAX_HISTORY_TURNS } from "@/lib/tauri";

import { buildHistory, type AiMessage } from "../hooks";

const turn = (
  id: string,
  role: AiMessage["role"],
  content: string,
  extra: Partial<AiMessage> = {},
): AiMessage => ({ id, role, content, tools: [], ...extra });

describe("buildHistory", () => {
  it("drops failed and empty turns", () => {
    const out = buildHistory([
      turn("a", "user", "q"),
      turn("b", "assistant", "", {
        error: { code: "AI_TIMEOUT", category: "network", message: "", retryable: true },
      }),
      turn("c", "assistant", ""),
    ]);
    expect(out).toEqual([{ role: "user", content: "q" }]);
  });

  it("keeps only the newest MAX_HISTORY_TURNS turns", () => {
    const many = Array.from({ length: MAX_HISTORY_TURNS + 5 }, (_, i) =>
      turn(`m${i}`, "user", `turn ${i}`),
    );
    const out = buildHistory(many);
    expect(out).toHaveLength(MAX_HISTORY_TURNS);
    expect(out[0]!.content).toBe("turn 5");
  });

  it("truncates a turn to MAX_HISTORY_TURN_LENGTH code points so the backend never refuses it", () => {
    const out = buildHistory([turn("a", "assistant", "😀".repeat(MAX_HISTORY_TURN_LENGTH + 10))]);
    expect(Array.from(out[0]!.content)).toHaveLength(MAX_HISTORY_TURN_LENGTH);
  });
});
