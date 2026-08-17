import { ShieldAlert } from "lucide-react";

import { StatusBadge } from "@/components/status-badge";
import type { ElevationTaskState } from "@/lib/tauri";
import { ELEVATED_BADGE_LABEL, ELEVATION_STATE_LABELS, ELEVATION_STATE_TONE } from "@/lib/tauri";

/**
 * Marks anything produced by an elevated read (requirement 7 of the phase).
 * Warning tone and a shield, but the word "Elevated" is what carries the
 * meaning: the badge still says what it is with colour and icons stripped
 * (PRD FR-1204).
 */
export function ElevatedBadge({ className }: { className?: string }) {
  return (
    <StatusBadge tone="warning" icon={ShieldAlert} className={className}>
      {ELEVATED_BADGE_LABEL}
    </StatusBadge>
  );
}

/**
 * Where an elevated task got to. The shield stays on every state so the row
 * never stops reading as elevated; only the tone moves.
 */
export function ElevationTaskBadge({
  state,
  className,
}: {
  state: ElevationTaskState;
  className?: string;
}) {
  return (
    <StatusBadge
      tone={ELEVATION_STATE_TONE[state]}
      icon={ShieldAlert}
      spinning={false}
      className={className}
    >
      {ELEVATION_STATE_LABELS[state]}
    </StatusBadge>
  );
}
