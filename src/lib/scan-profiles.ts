import type {
  PerformancePreset,
  ReparsePolicy,
  ScanDefaultSettings,
  ScanOptions,
  ScanProfileId,
} from "@/lib/tauri";

export interface ScanProfileDescriptor {
  id: ScanProfileId;
  label: string;
  description: string;
  /** Flags implied by the profile; `custom` starts from `standard` and unlocks toggles. */
  flags: Pick<
    ScanOptions,
    "collectAllocatedSize" | "collectReparseMetadata" | "collectFileIdentity" | "collectOwner"
  >;
}

/** PRD FR-205. Owner collection defaults on for Admin and stays optional elsewhere (FR-401). */
export const SCAN_PROFILE_DESCRIPTORS: Record<ScanProfileId, ScanProfileDescriptor> = {
  quick: {
    id: "quick",
    label: "Quick",
    description: "Enumeration with basic size and timestamps. Fastest first look.",
    flags: {
      collectAllocatedSize: false,
      collectReparseMetadata: false,
      collectFileIdentity: false,
      collectOwner: false,
    },
  },
  standard: {
    id: "standard",
    label: "Standard",
    description: "Quick plus allocated size, reparse and file identity metadata.",
    flags: {
      collectAllocatedSize: true,
      collectReparseMetadata: true,
      collectFileIdentity: true,
      collectOwner: false,
    },
  },
  admin: {
    id: "admin",
    label: "Admin",
    description: "Standard plus owner enrichment. Owner lookups run in the background.",
    flags: {
      collectAllocatedSize: true,
      collectReparseMetadata: true,
      collectFileIdentity: true,
      collectOwner: true,
    },
  },
  custom: {
    id: "custom",
    label: "Custom",
    description: "Choose exactly which metadata to collect and how links are followed.",
    flags: {
      collectAllocatedSize: true,
      collectReparseMetadata: true,
      collectFileIdentity: true,
      collectOwner: false,
    },
  },
};

export const REPARSE_POLICY_LABELS: Record<ReparsePolicy, { label: string; description: string }> =
  {
    never: {
      label: "Detect only (recommended)",
      description: "Record junctions, symlinks and mount points but never descend into them.",
    },
    mountPointsOnly: {
      label: "Follow volume mount points",
      description: "Descend into mounted volumes on this machine; other links are detected only.",
    },
    always: {
      label: "Follow all directory links",
      description:
        "Descend into every directory link. Cycles are prevented, but totals may double count.",
    },
  };

export const PERFORMANCE_PRESET_LABELS: Record<
  PerformancePreset,
  { label: string; description: string }
> = {
  low: { label: "Low", description: "Fewest workers; keeps the machine responsive." },
  balanced: { label: "Balanced", description: "Default worker budget for most volumes." },
  maximum: { label: "Maximum", description: "All available workers; best on fast local disks." },
};

/** Build fully-resolved options for a profile from the user's scan defaults. */
export function scanOptionsForProfile(
  profile: ScanProfileId,
  defaults: Pick<
    ScanDefaultSettings,
    "collectOwner" | "reparsePolicy" | "performancePreset" | "exclusions"
  >,
  previous?: ScanOptions,
): ScanOptions {
  const descriptor = SCAN_PROFILE_DESCRIPTORS[profile];
  const base: ScanOptions = {
    profile,
    ...descriptor.flags,
    reparsePolicy: defaults.reparsePolicy,
    performancePreset: previous?.performancePreset ?? defaults.performancePreset,
    exclusions: previous?.exclusions ?? [...defaults.exclusions],
  };
  if (profile === "custom" && previous) {
    // Custom keeps whatever the user had toggled so far.
    return { ...previous, profile: "custom" };
  }
  if (profile !== "admin") {
    // Owner stays optional for non-admin profiles (FR-401); keep the user's choice.
    base.collectOwner = previous?.collectOwner ?? defaults.collectOwner;
  }
  if (previous) base.reparsePolicy = previous.reparsePolicy;
  return base;
}
