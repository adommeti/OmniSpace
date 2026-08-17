/**
 * AI provider DTOs. Mirrors `src-tauri/src/ai/service.rs` and
 * `src-tauri/src/ai/provider.rs` exactly.
 *
 * There is deliberately no field anywhere in this file that carries the API
 * key: it travels frontend -> backend once, as the `key` argument of
 * `setAiApiKey`, and never comes back (PRD FR-1102).
 */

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
