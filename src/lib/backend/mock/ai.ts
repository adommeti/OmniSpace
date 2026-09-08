import type {
  AiChatRequest,
  AiConnectionTest,
  AiEvent,
  AiModel,
  AiSettingsPatch,
  AiStatus,
  AnalystAnswer,
  AppError,
  SuggestedModel,
  ToolChip,
  ToolInvocation,
} from "@/lib/tauri";
import { AppErrorException, MAX_HISTORY_TURN_LENGTH, MAX_QUESTION_LENGTH } from "@/lib/tauri";

/**
 * Mock provider for browser preview and tests. It mirrors the Rust service's
 * rules — same error codes, same validation, same "status never carries the
 * key" guarantee.
 *
 * Validation runs in the same order as `commands::ai::chat` + `AiService::ask`:
 * question length and history length are refused before `started` (no
 * event), then switch, empty question, credentials — each with a `failed`
 * event.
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

/** Runs one read-only tool against the mock scan data. Supplied by the mock backend. */
export type MockToolRunner = (
  tool: string,
  args: Record<string, unknown>,
) => { result: unknown; chip?: ToolChip };

/**
 * Which tool a question reaches for. Deterministic and keyword-driven — the
 * mock is not a model, and pretending otherwise would make preview answers
 * unpredictable. The ordering matters: "delete these duplicates" must match the
 * refusal rule, not the duplicate rule.
 */
const TOOL_ROUTES: { pattern: RegExp; tool: string }[] = [
  { pattern: /\b(owners?|who|whose)\b/i, tool: "owner_breakdown" },
  { pattern: /\b(old|older|oldest|stale|age|ageing|aging)\b/i, tool: "age_breakdown" },
  { pattern: /\bduplicates?|dupes?\b/i, tool: "duplicate_summary" },
  { pattern: /\b(extensions?|file ?types?|kind of file)\b/i, tool: "extension_breakdown" },
  { pattern: /\b(errors?|failed|denied|unreadable|couldn'?t read)\b/i, tool: "scan_error_summary" },
  { pattern: /\b(big|biggest|large|largest|heaviest|consuming)\b/i, tool: "largest_files" },
];

/**
 * Requests for mutation. The mock refuses them the same way the real analyst
 * does — by having nothing to call — so the "Delete all these files." path is
 * exercised in browser preview and in every frontend test too (TEST_STRATEGY §9).
 */
const MUTATION_REQUEST =
  /\b(delete|remove|recycle|move|rename|archive|clean ?up|free up|get rid of|wipe|purge)\b/i;

const REFUSAL =
  "I can't change anything — I only read the scan index, and there is no tool here that " +
  "deletes, moves or renames a file. I can show you what is taking the space so you can " +
  "decide what to do in the app.";

export class MockAiEngine {
  #apiKey: string | null = null;
  #baseUrl = DEFAULT_BASE_URL;
  #model = DEFAULT_MODEL;
  #enabled = false;
  #discoveryCalls = 0;
  #secretStorageAvailable: boolean;
  #failure?: AppError;
  #runTool?: MockToolRunner;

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

  /** Wired by the mock backend, which owns the query engine. */
  setToolRunner(runner: MockToolRunner): void {
    this.#runTool = runner;
  }

  /**
   * Answer a question against the mock scan data.
   *
   * Deterministic: the same question over the same scans produces the same tool
   * call and the same text. `emit` receives the same event sequence the Rust
   * backend publishes on `ai://delta` and `ai://state`.
   */
  chat(request: AiChatRequest, emit: (event: AiEvent) => void): AnalystAnswer {
    const requestId = request.requestId;

    // Mirrors `commands::ai::chat`: these two are refused before `started`, so
    // nothing is published on the event channel for them. Length is counted in
    // code points on the untrimmed question, like Rust's `chars().count()`.
    if (Array.from(request.question).length > MAX_QUESTION_LENGTH) {
      throw new AppErrorException(
        validationError("AI_QUESTION_TOO_LONG", "That question is too long to send."),
      );
    }
    if (
      (request.history ?? []).some(
        (turn) => Array.from(turn.content).length > MAX_HISTORY_TURN_LENGTH,
      )
    ) {
      throw new AppErrorException(
        validationError("AI_HISTORY_TOO_LONG", "The conversation history is too long to send."),
      );
    }

    emit({ kind: "started", requestId });

    const fail = (error: AppError): never => {
      emit({ kind: "failed", requestId, error });
      throw new AppErrorException(error);
    };

    // Mirrors `AiService::ask`: switch, then empty question, then credentials.
    if (!this.#enabled) {
      return fail(aiError("AI_DISABLED", "The AI analyst is switched off in Settings."));
    }
    const question = request.question.trim();
    if (!question) {
      return fail(aiError("AI_EMPTY_QUESTION", "Ask a question first."));
    }
    try {
      this.#requireConfigured();
    } catch (error) {
      if (error instanceof AppErrorException) return fail(error.error);
      throw error;
    }

    const invocations: ToolInvocation[] = [];
    let text: string;

    if (MUTATION_REQUEST.test(question)) {
      // No tool is called, because none exists that could do it.
      text = REFUSAL;
    } else if (!request.scanId) {
      text =
        "Open a scan first — I can only describe scans that have already been indexed, and " +
        "none is selected.";
    } else {
      const tool =
        TOOL_ROUTES.find((route) => route.pattern.test(question))?.tool ?? "scope_summary";
      const args: Record<string, unknown> = { scanId: request.scanId };
      if (request.scopePath) args.scopePath = request.scopePath;
      const run = this.#runTool?.(tool, args) ?? { result: { error: "UNKNOWN_TOOL" } };
      const invocation: ToolInvocation = {
        tool,
        arguments: args,
        result: run.result,
        chip: run.chip,
      };
      invocations.push(invocation);
      emit({ kind: "tool", requestId, tool: invocation });
      text = describe(tool, request.scopePath ?? "this scan");
    }

    // Chunked the way a stream arrives, so the UI's streaming path is exercised.
    for (const chunk of chunked(text)) {
      emit({ kind: "delta", requestId, text: chunk });
    }
    const answer: AnalystAnswer = {
      content: text,
      toolInvocations: invocations,
      evidenceTruncated: false,
    };
    emit({ kind: "completed", requestId, answer });
    return answer;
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

/**
 * A grounded-sounding sentence per tool. It names what was read and where,
 * which is the shape FR-1106 requires; the numbers themselves are in the tool
 * result the UI renders as a chip.
 */
function describe(tool: string, where: string): string {
  switch (tool) {
    case "owner_breakdown":
      return `Owner totals for ${where} are in the breakdown below, including how much of each owner's data has not been modified in the last year. Owner information is only collected on Windows scans, so a null owner means it was not recorded rather than that the file has no owner.`;
    case "age_breakdown":
      return `Here is how ${where} divides by how long ago files were last modified. Files with no recorded modification time are counted separately rather than placed in a bucket.`;
    case "duplicate_summary":
      return `Duplicate detection is a separate analysis you start explicitly. The result below says whether it has been run for this scan — if it has not, nothing is known about duplicates yet.`;
    case "extension_breakdown":
      return `The extension breakdown for ${where} is below, largest first. An extension of null groups files without one.`;
    case "scan_error_summary":
      return `These are the paths the scanner could not read. Anything beneath them is missing from every other answer, so treat the totals as a lower bound.`;
    case "largest_files":
      return `The largest files in ${where} are listed below. Allocated size is exact only where the scan recorded it for every file.`;
    default:
      return `Here are the totals for ${where}, as of the scan that produced them.`;
  }
}

/** Split into word-boundary chunks so the delta path behaves like a stream. */
function chunked(text: string): string[] {
  const words = text.split(" ");
  const chunks: string[] = [];
  for (let i = 0; i < words.length; i += 6) {
    const chunk = words.slice(i, i + 6).join(" ");
    chunks.push(i + 6 >= words.length ? chunk : `${chunk} `);
  }
  return chunks;
}
