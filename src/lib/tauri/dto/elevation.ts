/**
 * Elevated (administrator) scan requests (PRD §11, ADR-015). Mirrors
 * `src-tauri/src/elevation/*` and the protocol types in the helper crate.
 *
 * Note what is *not* here, and must never be added: no pipe name, no process
 * handle, no request token, no verb string. The frontend asks for one root to
 * be re-read with elevation and watches the resulting task; authority is fixed
 * by the backend at launch, not by anything this file can describe
 * (ADR-015 decision 6).
 */
import type { AppError } from "../errors";

/**
 * What this build can offer. `supported: false` always carries a `reason`, so
 * the UI can refuse loudly instead of hiding the affordance.
 */
export interface ElevationCapabilities {
  supported: boolean;
  /** Why elevation is unavailable; `null` when it is available. */
  reason: string | null;
  /** Whether the helper binary is code-signed. False in every current build. */
  signed: boolean;
  /** Whether the `elevated-writes` feature is compiled in (off by default). */
  writeVerbsEnabled: boolean;
  /** Where the app would launch the helper from; `null` when unsupported. */
  helperPath: string | null;
}

/** One path the unelevated scan could not read, from the scan's error table. */
export interface ElevationDeniedPath {
  path: string;
  /** Win32 code as recorded during enumeration (5 is access denied). */
  osCode: number | null;
  message: string;
}

/**
 * `declined` is the user answering "No" at the Windows prompt. It is a normal
 * outcome, not a failure: `ERROR_CANCELLED` never becomes an error state
 * (ADR-015 decision 1). `cancelled` is the user stopping a running task —
 * the same wire name scans, operations and duplicate runs use, and like
 * `declined` it carries no `failure`.
 */
export type ElevationTaskState =
  "requesting" | "running" | "completed" | "declined" | "cancelled" | "failed";

export interface ElevationTask {
  taskId: string;
  scanId: string;
  /** The single folder this elevation authorises. A second root needs a second prompt. */
  root: string;
  state: ElevationTaskState;
  startedAt: number;
  completedAt: number | null;
  entriesSeen: number;
  failure: AppError | null;
}

export const ACTIVE_ELEVATION_STATES = [
  "requesting",
  "running",
] as const satisfies readonly ElevationTaskState[];

export function isActiveElevationTask(state: ElevationTaskState): boolean {
  return (ACTIVE_ELEVATION_STATES as readonly ElevationTaskState[]).includes(state);
}

/**
 * Labels used wherever an elevated task is named. Kept in one place so a
 * button, a badge and a status line never disagree about what happened —
 * mirrors `OPERATION_LABELS`.
 */
export const ELEVATION_STATE_LABELS = {
  requesting: "Waiting for Windows",
  running: "Running elevated",
  completed: "Elevated scan complete",
  declined: "Elevation declined",
  cancelled: "Elevated scan cancelled",
  failed: "Elevated scan failed",
} as const satisfies Record<ElevationTaskState, string>;

/**
 * Visual weight, in the `StatusBadge` tone vocabulary. `declined` and
 * `cancelled` are deliberately neutral: the user made a choice, and a choice
 * is not a fault.
 */
export const ELEVATION_STATE_TONE = {
  requesting: "warning",
  running: "info",
  completed: "success",
  declined: "neutral",
  cancelled: "neutral",
  failed: "destructive",
} as const satisfies Record<
  ElevationTaskState,
  "neutral" | "info" | "success" | "warning" | "destructive"
>;

export type ElevationTone = (typeof ELEVATION_STATE_TONE)[ElevationTaskState];

/**
 * The marker that says a result came from an elevated read (requirement 7 of
 * the phase). A word, not a colour: the badge is legible with styling off
 * (PRD FR-1204).
 */
export const ELEVATED_BADGE_LABEL = "Elevated";

/**
 * Said in full wherever elevation is offered by an unsigned build. There is no
 * signature for Windows to name, so the prompt attributes the request to an
 * unknown publisher, and the user is told that before they see it rather than
 * left to wonder (ADR-015 decision 5).
 */
export const UNSIGNED_PUBLISHER_WARNING =
  "This build is not code-signed, so the Windows prompt will say the publisher is unknown. " +
  "Only continue if you started this scan yourself.";

/** How many denied paths the UI ever asks for. Nothing requests "all of them". */
export const MAX_DENIED_PATHS = 200;
