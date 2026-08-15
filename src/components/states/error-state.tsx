import { AlertTriangle, RefreshCw } from "lucide-react";
import type { ReactNode } from "react";

import { Button } from "@/components/ui/button";
import type { AppError } from "@/lib/tauri";

import { StatePanel } from "./state-panel";

interface ErrorStateProps {
  /** Structured backend error; message/details/code are surfaced, never a generic string. */
  error: AppError;
  title?: string;
  onRetry?: () => void;
  action?: ReactNode;
  compact?: boolean;
  className?: string;
}

const CATEGORY_TITLES: Record<AppError["category"], string> = {
  validation: "Invalid request",
  permission: "Access denied",
  filesystem: "Filesystem error",
  network: "Network unavailable",
  database: "Storage error",
  import: "Import failed",
  operation: "Operation failed",
  ai: "AI provider error",
  internal: "Unexpected error",
};

export function ErrorState({ error, title, onRetry, action, compact, className }: ErrorStateProps) {
  return (
    <StatePanel
      icon={AlertTriangle}
      role="alert"
      tone="destructive"
      compact={compact}
      className={className}
      title={title ?? CATEGORY_TITLES[error.category]}
      description={
        <>
          <span>{error.message}</span>
          {error.details && <span className="mt-1 block">{error.details}</span>}
          <span className="mt-1 block font-mono text-[11px] opacity-70">
            {error.code}
            {error.osCode !== undefined && ` · OS ${error.osCode}`}
            {error.path && ` · ${error.path}`}
          </span>
        </>
      }
      action={
        <>
          {onRetry && (
            <Button size="sm" variant="outline" onClick={onRetry}>
              <RefreshCw aria-hidden="true" /> {error.retryable ? "Retry" : "Try again"}
            </Button>
          )}
          {action}
        </>
      }
    />
  );
}
