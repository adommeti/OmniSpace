import { Inbox, type LucideIcon } from "lucide-react";
import type { ReactNode } from "react";

import { StatePanel } from "./state-panel";

interface EmptyStateProps {
  title: string;
  description?: ReactNode;
  action?: ReactNode;
  icon?: LucideIcon;
  compact?: boolean;
  className?: string;
}

export function EmptyState({ icon = Inbox, ...props }: EmptyStateProps) {
  return <StatePanel icon={icon} role="status" {...props} />;
}
