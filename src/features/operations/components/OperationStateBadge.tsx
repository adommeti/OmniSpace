import { StatusBadge } from "@/components/status-badge";
import type { ItemOutcome, OperationState } from "@/lib/tauri";

const STATE_LABEL: Record<OperationState, string> = {
  ready: "Ready",
  running: "Running",
  completed: "Completed",
  completedWithErrors: "Completed with issues",
  cancelled: "Cancelled",
  failed: "Failed",
};

const STATE_TONE = {
  ready: "neutral",
  running: "info",
  completed: "success",
  completedWithErrors: "warning",
  cancelled: "neutral",
  failed: "destructive",
} as const;

/** Never colour-only: the label carries the meaning (PRD FR-1204). */
export function OperationStateBadge({ state }: { state: OperationState }) {
  return <StatusBadge tone={STATE_TONE[state]}>{STATE_LABEL[state]}</StatusBadge>;
}

const OUTCOME_LABEL: Record<ItemOutcome, string> = {
  pending: "Pending",
  succeeded: "Done",
  skipped: "Skipped",
  failed: "Failed",
};

const OUTCOME_TONE = {
  pending: "neutral",
  succeeded: "success",
  skipped: "warning",
  failed: "destructive",
} as const;

export function ItemOutcomeBadge({ outcome }: { outcome: ItemOutcome }) {
  return <StatusBadge tone={OUTCOME_TONE[outcome]}>{OUTCOME_LABEL[outcome]}</StatusBadge>;
}
