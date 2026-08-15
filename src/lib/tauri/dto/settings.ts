import type { PerformancePreset, ReparsePolicy, ScanProfileId } from "./scans";

/**
 * Non-secret application settings (PRD FR-1300) stored in the catalog DB.
 * Secrets (AI keys) never appear here; they live in the OS secret store.
 */
export interface ScanDefaultSettings {
  profile: ScanProfileId;
  collectOwner: boolean;
  reparsePolicy: ReparsePolicy;
  performancePreset: PerformancePreset;
  exclusions: string[];
  /** Offer "remember this location" checked by default. */
  rememberLocations: boolean;
}

export interface PerformanceSettings {
  globalScanConcurrency: number;
  metadataWorkers: number;
  ownerWorkers: number;
  localHashWorkers: number;
  networkHashWorkers: number;
}

export interface AppSettings {
  /** Schema version of this DTO. */
  version: 1;
  scanDefaults: ScanDefaultSettings;
  performance: PerformanceSettings;
}

export const PERFORMANCE_LIMITS = {
  globalScanConcurrency: { min: 1, max: 8 },
  metadataWorkers: { min: 1, max: 32 },
  ownerWorkers: { min: 1, max: 16 },
  localHashWorkers: { min: 1, max: 16 },
  networkHashWorkers: { min: 1, max: 8 },
} as const satisfies Record<keyof PerformanceSettings, { min: number; max: number }>;

export const DEFAULT_APP_SETTINGS: AppSettings = {
  version: 1,
  scanDefaults: {
    profile: "standard",
    collectOwner: false,
    reparsePolicy: "never",
    performancePreset: "balanced",
    exclusions: [],
    rememberLocations: true,
  },
  performance: {
    globalScanConcurrency: 4,
    metadataWorkers: 8,
    ownerWorkers: 2,
    localHashWorkers: 4,
    networkHashWorkers: 2,
  },
};
