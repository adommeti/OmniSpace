import {
  AlertTriangle,
  Ban,
  CheckCircle2,
  Clock,
  Loader2,
  PauseCircle,
  RefreshCw,
  XCircle,
  type LucideIcon,
} from "lucide-react";

import type { LocationAccess, ScanPhase, ScanState } from "@/lib/tauri";

export type StatusTone = "neutral" | "info" | "success" | "warning" | "destructive";

interface ScanStateDescriptor {
  label: string;
  tone: StatusTone;
  icon: LucideIcon;
  spinning?: boolean;
}

export const SCAN_STATE_DESCRIPTORS: Record<ScanState, ScanStateDescriptor> = {
  queued: { label: "Queued", tone: "neutral", icon: Clock },
  running: { label: "Scanning", tone: "info", icon: Loader2, spinning: true },
  paused: { label: "Paused", tone: "warning", icon: PauseCircle },
  cancelling: { label: "Cancelling", tone: "warning", icon: Loader2, spinning: true },
  cancelled: { label: "Cancelled", tone: "neutral", icon: Ban },
  completed: { label: "Completed", tone: "success", icon: CheckCircle2 },
  completedWithErrors: { label: "Completed with errors", tone: "warning", icon: AlertTriangle },
  failed: { label: "Failed", tone: "destructive", icon: XCircle },
  stale: { label: "Stale", tone: "warning", icon: RefreshCw },
};

export const PHASE_LABELS: Record<ScanPhase, string> = {
  queued: "Queued",
  enumerating: "Enumerating files",
  aggregating: "Aggregating folders",
  enriching: "Resolving owners",
  finalizing: "Finalizing",
};

/** Location access badge copy/tone (PRD FR-102). */
export const ACCESS_BADGE: Record<LocationAccess, { label: string; tone: StatusTone }> = {
  available: { label: "Available", tone: "success" },
  denied: { label: "Access denied", tone: "warning" },
  unavailable: { label: "Unreachable", tone: "destructive" },
  unknown: { label: "Not checked", tone: "neutral" },
};
