import { useLocalPref } from "@/features/explorer";

const DISCLOSURE_KEY = "omnispace.ai.disclosure";

function isAccepted(value: unknown): value is boolean {
  return typeof value === "boolean";
}

/**
 * Whether the first-use privacy disclosure has been acknowledged
 * (PRD FR-1105).
 *
 * Persisted per machine rather than per conversation: it explains what leaves
 * the machine, which does not change between questions, and re-asking on every
 * question would train people to dismiss it unread.
 */
export function useAiDisclosure(): {
  accepted: boolean;
  accept: () => void;
  reset: () => void;
} {
  const [accepted, setAccepted] = useLocalPref<boolean>(DISCLOSURE_KEY, false, isAccepted);
  return {
    accepted,
    accept: () => setAccepted(true),
    reset: () => setAccepted(false),
  };
}
