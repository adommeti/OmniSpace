/**
 * AI provider DTOs. Mirrors `src-tauri/src/ai/service.rs` and
 * `src-tauri/src/ai/provider.rs` exactly.
 *
 * There is deliberately no field anywhere in this file that carries the API
 * key: it travels frontend -> backend once, as the `key` argument of
 * `setAiApiKey`, and never comes back (PRD FR-1102).
 */
import type { AppError } from "../errors";

/** Which protected store the backend files the key in. */
export type SecretStorageKind = "windowsCredentialManager" | "macosKeychain" | "unavailable";

/** A `syn:` alias the backend suggests alongside discovered models. */
export interface SuggestedModel {
  id: string;
  label: string;
  description: string;
}

/** Everything the Settings page knows about the provider. No secrets. */
export interface AiStatus {
  /** A key is stored. Never the key itself. */
  configured: boolean;
  /** Global AI on/off switch (PRD FR-1105). */
  enabled: boolean;
  baseUrl: string;
  model: string;
  /** `baseUrl` is not HTTPS — the UI must warn. */
  insecureTransport: boolean;
  secretStorage: SecretStorageKind;
  /** False when this machine has no OS credential store. */
  secretStorageAvailable: boolean;
  suggestedModels: SuggestedModel[];
}

/** Partial settings update; omitted fields are left alone. */
export interface AiSettingsPatch {
  baseUrl?: string;
  model?: string;
  enabled?: boolean;
}

/** One model from the provider's discovery endpoint. */
export interface AiModel {
  id: string;
  contextLength?: number;
  alwaysOn?: boolean;
  provider?: string;
}

/** Result of "Test connection" — a discovery round-trip, no tokens spent. */
export interface AiConnectionTest {
  ok: boolean;
  baseUrl: string;
  insecureTransport: boolean;
  modelCount: number;
  sampleModels: string[];
  elapsedMs: number;
}

// ---------------------------------------------------------------------------
// Analyst (Phase 13). Mirrors `src-tauri/src/ai/{analyst,events,tools}.rs`.
// ---------------------------------------------------------------------------

/**
 * The workspace views a tool chip can navigate to. Matches `ChipView` in
 * `src-tauri/src/ai/tools/mod.rs` and the `WorkspaceView` union in
 * `@/features/explorer`. A chip whose view is not in this list is dropped
 * rather than rendered: chips come back over IPC alongside model output, so
 * the route is validated before it becomes a link (ADR-014 decision 5).
 */
export type ChipView =
  "overview" | "files" | "treemap" | "extensions" | "age" | "owners" | "errors";

export const CHIP_VIEWS: readonly ChipView[] = [
  "overview",
  "files",
  "treemap",
  "extensions",
  "age",
  "owners",
  "errors",
] as const;

export function isChipView(value: unknown): value is ChipView {
  return typeof value === "string" && (CHIP_VIEWS as readonly string[]).includes(value);
}

/** Where a tool-use chip links to (UX_SPEC §11). */
export interface ToolChip {
  /** "Owner analysis · 365d" — label · parameter. */
  label: string;
  scanId: string;
  view: ChipView;
  /** Route query parameters, as `[key, value]` pairs (ADR-007 decision 4). */
  params: [string, string][];
}

/** One serviced tool call: what was asked, what came back, where to go. */
export interface ToolInvocation {
  tool: string;
  arguments: unknown;
  result: unknown;
  chip?: ToolChip;
}

export interface AiChatUsage {
  promptTokens: number;
  completionTokens: number;
  totalTokens: number;
}

/** A finished answer. */
export interface AnalystAnswer {
  content: string;
  toolInvocations: ToolInvocation[];
  usage?: AiChatUsage;
  /** The backend hit its tool-call or byte ceiling and answered with what it had. */
  evidenceTruncated: boolean;
}

/**
 * A prior turn. Only `user` and `assistant` exist by design: the system rules
 * and tool results are assembled in Rust, so the frontend cannot inject a rule
 * or forge a tool result.
 */
export interface AiChatTurn {
  role: "user" | "assistant";
  content: string;
}

export interface AiChatRequest {
  /** Correlates the answer with the events it emits. */
  requestId: string;
  question: string;
  scanId?: string;
  scopePath?: string;
  history?: AiChatTurn[];
}

export type AiEventKind = "started" | "delta" | "tool" | "completed" | "failed";

/**
 * One payload for both `ai://delta` and `ai://state`, discriminated by `kind` —
 * the same shape the scan, duplicate, operation and import/export channels use.
 */
export interface AiEvent {
  kind: AiEventKind;
  requestId: string;
  text?: string;
  tool?: ToolInvocation;
  answer?: AnalystAnswer;
  error?: AppError;
}

/** Longest question the backend accepts (`commands::ai::MAX_QUESTION_CHARS`). */
export const MAX_QUESTION_LENGTH = 4_000;

/** Most prior turns the backend replays (`commands::ai::MAX_HISTORY_TURNS`); older ones are dropped. */
export const MAX_HISTORY_TURNS = 20;

/** Longest single history turn the backend accepts (`commands::ai::MAX_HISTORY_TURN_CHARS`), in code points. */
export const MAX_HISTORY_TURN_LENGTH = 16_000;

/** Placeholder shown in the key field once a key is stored. */
export const MASKED_API_KEY = "••••••••••••••••";

/** Longest key the backend accepts (`config::MAX_API_KEY_LEN`). */
export const MAX_API_KEY_LENGTH = 512;

export function secretStorageLabel(kind: SecretStorageKind): string {
  switch (kind) {
    case "windowsCredentialManager":
      return "Windows Credential Manager";
    case "macosKeychain":
      return "macOS Keychain";
    case "unavailable":
      return "No secure store on this machine";
  }
}
