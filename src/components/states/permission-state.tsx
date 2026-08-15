import { ShieldAlert } from "lucide-react";
import type { ReactNode } from "react";

import { StatePanel } from "./state-panel";

interface PermissionStateProps {
  title?: string;
  /** What was denied, e.g. a path. Rendered as data, not markup. */
  resource?: string;
  description?: ReactNode;
  /** e.g. "Rescan elevated" — elevation is always explicit and scoped. */
  action?: ReactNode;
  compact?: boolean;
  className?: string;
}

export function PermissionState({
  title = "Permission required",
  resource,
  description,
  action,
  compact,
  className,
}: PermissionStateProps) {
  return (
    <StatePanel
      icon={ShieldAlert}
      role="alert"
      tone="warning"
      compact={compact}
      className={className}
      title={title}
      description={
        <>
          {resource && <span className="block font-mono text-[11px] break-all">{resource}</span>}
          <span className="mt-1 block">
            {description ??
              "The current account cannot read this location. Results are partial; inaccessible folders are recorded as scan errors, not skipped silently."}
          </span>
        </>
      }
      action={action}
    />
  );
}
