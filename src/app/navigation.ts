import {
  Activity,
  BarChart3,
  Bot,
  Copy,
  FolderSearch,
  Home,
  Palette,
  Settings,
  Wrench,
  type LucideIcon,
} from "lucide-react";

/** Primary navigation per UX_SPEC.md §2 (+ dev-only design demo). */
export const ROUTES = [
  "home",
  "scans",
  "analyze",
  "duplicates",
  "operations",
  "ai",
  "settings",
  "diagnostics",
  "design",
] as const;

export type RouteId = (typeof ROUTES)[number];

export interface NavItem {
  id: RouteId;
  label: string;
  icon: LucideIcon;
  /** Rendered in the bottom group of the rail. */
  secondary?: boolean;
  devOnly?: boolean;
}

export const NAV_ITEMS: readonly NavItem[] = [
  { id: "home", label: "Home", icon: Home },
  { id: "scans", label: "Scans", icon: FolderSearch },
  { id: "analyze", label: "Analyze", icon: BarChart3 },
  { id: "duplicates", label: "Duplicates", icon: Copy },
  { id: "operations", label: "Operations", icon: Wrench },
  { id: "ai", label: "AI Analyst", icon: Bot },
  { id: "settings", label: "Settings", icon: Settings, secondary: true },
  { id: "diagnostics", label: "Diagnostics", icon: Activity, secondary: true },
  { id: "design", label: "Design system", icon: Palette, secondary: true, devOnly: true },
];

export function visibleNavItems(dev: boolean): NavItem[] {
  return NAV_ITEMS.filter((item) => dev || !item.devOnly);
}
