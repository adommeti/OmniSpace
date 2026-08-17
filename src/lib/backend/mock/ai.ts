import type {
  AiConnectionTest,
  AiModel,
  AiSettingsPatch,
  AiStatus,
  AppError,
  SuggestedModel,
} from "@/lib/tauri";
import { AppErrorException } from "@/lib/tauri";

/**
 * Mock provider for browser preview and tests. It mirrors the Rust service's
 * rules — same error codes, same validation, same "status never carries the
 * key" guarantee.
 *
 * The key lives in a module-private variable for the lifetime of the engine and
 * is never handed to `KeyValueStorage`: the mock must not be the reason a
 * secret ends up in `localStorage` (PRD FR-1102).
 */

const DEFAULT_BASE_URL = "https://api.synthetic.new/openai/v1";
const DEFAULT_MODEL = "syn:large:text";
const MAX_API_KEY_LEN = 512;

/** Mirrors `SUGGESTED_MODELS` in `src-tauri/src/ai/config.rs`. */
const SUGGESTED_MODELS: SuggestedModel[] = [
  {
    id: "syn:large:text",
    label: "Large text",
    description: "Recommended for analysis. Routes to the current large text model.",
  },
  {
    id: "syn:small:text",
    label: "Small text",
    description: "Faster and cheaper for short questions.",
  },
  {
    id: "syn:large:vision",
    label: "Large vision",
    description: "Vision-capable; OmniSpace never sends images.",
  },
  {
    id: "syn:small:vision",
    label: "Small vision",
    description: "Smaller vision-capable model.",
  },
];

/** Deterministic stand-in for a `/models` response. */
const DISCOVERED_MODELS: AiModel[] = [
  { id: "hf:moonshotai/Kimi-K3", contextLength: 524_288, alwaysOn: true, provider: "synthetic" },
  { id: "hf:openai/gpt-oss-120b", contextLength: 131_072, alwaysOn: true, provider: "synthetic" },
  { id: "hf:zai-org/GLM-4.7-Flash", contextLength: 196_608, alwaysOn: true, provider: "synthetic" },
  { id: "hf:zai-org/GLM-5.2", contextLength: 524_288, alwaysOn: true, provider: "synthetic" },
];

function aiError(code: string, message: string, retryable = false): AppError {
  return { code, category: "ai", message, retryable };
}

function validationError(code: string, message: string): AppError {
  return { code, category: "validation", message, retryable: false };
}

function normalizeBaseUrl(raw: string): string {
  const trimmed = raw.trim();
  let url: URL;
  try {
    url = new URL(trimmed);
  } catch {
    throw new AppErrorException(
      validationError(
        "AI_INVALID_BASE_URL",
        "That is not a valid URL. Include the scheme, e.g. https://api.synthetic.new/openai/v1.",
      ),
    );
  }
  if (url.protocol !== "https:" && url.protocol !== "http:") {
    throw new AppErrorException(
      validationError(
        "AI_INVALID_BASE_URL",
        "The base URL must start with https:// (or http:// for a local development server).",
      ),
    );
  }
  if (url.username || url.password) {
    throw new AppErrorException(
      validationError(
        "AI_INVALID_BASE_URL",
        "Remove the username/password from the URL. The API key is stored separately.",
      ),
    );
  }
  if (url.search || url.hash) {
    throw new AppErrorException(
      validationError(
        "AI_INVALID_BASE_URL",
        "The base URL must not contain a query string or fragment.",
      ),
    );
  }
  return url.toString().replace(/\/+$/, "");
}

export interface MockAiOptions {
  /** Simulate a machine with no OS credential store. */
  secretStorageAvailable?: boolean;
  /** Fail every provider call with this error (rate limits, bad key, ...). */
  failure?: AppError;
}

export class MockAiEngine {
  #apiKey: string | null = null;
  #baseUrl = DEFAULT_BASE_URL;
  #model = DEFAULT_MODEL;
  #enabled = false;
  #discoveryCalls = 0;
  #secretStorageAvailable: boolean;
  #failure?: AppError;

  constructor(options: MockAiOptions = {}) {
    this.#secretStorageAvailable = options.secretStorageAvailable ?? true;
    this.#failure = options.failure;
  }

  /** Tests only: make the next provider calls fail (or stop failing). */
  setFailure(failure?: AppError): void {
    this.#failure = failure;
  }

  /** Tests only: how many discovery round-trips the "provider" has served. */
  get discoveryCalls(): number {
    return this.#discoveryCalls;
  }

  status(): AiStatus {
    return {
      configured: this.#apiKey !== null,
      enabled: this.#enabled,
      baseUrl: this.#baseUrl,
      model: this.#model,
      insecureTransport: !this.#baseUrl.startsWith("https://"),
      secretStorage: this.#secretStorageAvailable ? "windowsCredentialManager" : "unavailable",
      secretStorageAvailable: this.#secretStorageAvailable,
      suggestedModels: SUGGESTED_MODELS.map((m) => ({ ...m })),
    };
  }

  updateSettings(patch: AiSettingsPatch): AiStatus {
    if (patch.baseUrl !== undefined) this.#baseUrl = normalizeBaseUrl(patch.baseUrl);
    if (patch.model !== undefined) {
      const model = patch.model.trim();
      if (!model || model.length > 200) {
        throw new AppErrorException(
          validationError(
            "AI_INVALID_MODEL",
            "Choose a model, or type a model id from the provider.",
          ),
        );
      }
      this.#model = model;
    }
    if (patch.enabled !== undefined) this.#enabled = patch.enabled;
    return this.status();
  }

  setApiKey(key: string): AiStatus {
    const trimmed = key.trim();
    if (!trimmed) {
      throw new AppErrorException(
        validationError(
          "AI_INVALID_API_KEY",
          "Paste an API key, or use Clear to remove the stored one.",
        ),
      );
    }
    if (trimmed.length > MAX_API_KEY_LEN) {
      throw new AppErrorException(
        validationError(
          "AI_INVALID_API_KEY",
          `That key is longer than ${MAX_API_KEY_LEN} characters.`,
        ),
      );
    }
    if (/\s/.test(trimmed)) {
      throw new AppErrorException(
        validationError(
          "AI_INVALID_API_KEY",
          "That key contains spaces or line breaks. Paste only the key value.",
        ),
      );
    }
    if (!this.#secretStorageAvailable) {
      throw new AppErrorException({
        code: "SECRET_STORE_UNAVAILABLE",
        category: "internal",
        message: "This platform has no supported secure credential store.",
        retryable: false,
      });
    }
    this.#apiKey = trimmed;
    return this.status();
  }

  clearApiKey(): AiStatus {
    this.#apiKey = null;
    return this.status();
  }

  listModels(): AiModel[] {
    this.#requireConfigured();
    this.#discoveryCalls += 1;
    return DISCOVERED_MODELS.map((m) => ({ ...m }));
  }

  testConnection(): AiConnectionTest {
    const models = this.listModels();
    return {
      ok: true,
      baseUrl: this.#baseUrl,
      insecureTransport: !this.#baseUrl.startsWith("https://"),
      modelCount: models.length,
      sampleModels: models.slice(0, 5).map((m) => m.id),
      elapsedMs: 120,
    };
  }

  #requireConfigured(): void {
    if (this.#apiKey === null) {
      throw new AppErrorException(
        aiError(
          "AI_NOT_CONFIGURED",
          "Add a Synthetic API key in Settings before using the AI analyst.",
        ),
      );
    }
    if (this.#failure) throw new AppErrorException(this.#failure);
  }
}
