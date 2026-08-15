/**
 * Application error DTO. Mirrors `AppError` in `src-tauri/src/error.rs`.
 * Keep the two in sync; the Rust side is the source of truth.
 */
export const ERROR_CATEGORIES = [
  "validation",
  "permission",
  "filesystem",
  "network",
  "database",
  "import",
  "operation",
  "ai",
  "internal",
] as const;

export type ErrorCategory = (typeof ERROR_CATEGORIES)[number];

export interface AppError {
  code: string;
  category: ErrorCategory;
  message: string;
  details?: string;
  retryable: boolean;
  path?: string;
  osCode?: number;
}

const CATEGORY_SET: ReadonlySet<string> = new Set(ERROR_CATEGORIES);

export function isAppError(value: unknown): value is AppError {
  if (typeof value !== "object" || value === null) return false;
  const v = value as Record<string, unknown>;
  return (
    typeof v.code === "string" &&
    typeof v.category === "string" &&
    CATEGORY_SET.has(v.category) &&
    typeof v.message === "string" &&
    typeof v.retryable === "boolean"
  );
}

/** Thrown by the typed client so callers can `instanceof` and still read the DTO. */
export class AppErrorException extends Error {
  readonly error: AppError;

  constructor(error: AppError) {
    super(error.message);
    this.name = "AppErrorException";
    this.error = error;
  }
}

/** Raised when the frontend runs outside the Tauri runtime (plain browser dev). */
export const RUNTIME_UNAVAILABLE: AppError = {
  code: "RUNTIME_UNAVAILABLE",
  category: "internal",
  message: "The OmniSpace backend is not available in this environment.",
  retryable: false,
};

/** Normalise anything thrown across the IPC boundary into an AppError. */
export function toAppError(value: unknown): AppError {
  if (value instanceof AppErrorException) return value.error;
  if (isAppError(value)) return value;
  if (value instanceof Error) {
    return {
      code: "IPC_ERROR",
      category: "internal",
      message: value.message,
      retryable: false,
    };
  }
  return {
    code: "UNKNOWN_ERROR",
    category: "internal",
    message: typeof value === "string" ? value : "An unknown error occurred.",
    retryable: false,
  };
}
