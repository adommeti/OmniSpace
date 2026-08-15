import type { LocationAccess, LocationValidation, TargetKind, VolumeInfo } from "@/lib/tauri";

/** A location the user has picked in step 1, before it becomes a scan target. */
export interface SelectedTarget {
  /** Normalised display path; unique key within the selection. */
  displayPath: string;
  targetKind: TargetKind;
  displayName: string;
  access: LocationAccess;
  filesystem?: string;
  capacityBytes: number | null;
  freeBytes: number | null;
  warnings: string[];
  /** Backend explanation when access is denied/unavailable. */
  accessMessage?: string;
}

export function volumeToTarget(volume: VolumeInfo): SelectedTarget {
  const kindLabel = volume.kind === "mapped" ? "Mapped drive" : "Volume";
  return {
    displayPath: volume.rootPath,
    targetKind: volume.kind === "mapped" ? "mappedDrive" : "localVolume",
    displayName: `${volume.driveLetter}: ${volume.label || kindLabel}`,
    access: volume.ready ? "available" : "unavailable",
    filesystem: volume.filesystem,
    capacityBytes: volume.capacityBytes,
    freeBytes: volume.freeBytes,
    warnings: [],
  };
}

export function validationToTarget(
  validation: LocationValidation,
  displayName?: string,
): SelectedTarget {
  return {
    displayPath: validation.displayPath,
    targetKind: validation.targetKind,
    displayName: displayName?.trim() || defaultNameFor(validation.displayPath),
    access: validation.access,
    filesystem: validation.filesystem,
    capacityBytes: validation.capacityBytes,
    freeBytes: validation.freeBytes,
    warnings: validation.warnings,
    accessMessage: validation.error?.message,
  };
}

/** `\\server\share\folder` → `server share\folder`; `D:\Data` → `D:\Data`. */
export function defaultNameFor(displayPath: string): string {
  if (displayPath.startsWith("\\\\")) {
    const [server, ...rest] = displayPath.slice(2).split("\\");
    return `${server ?? ""} ${rest.join("\\")}`.trim();
  }
  return displayPath;
}

export function sameTarget(a: Pick<SelectedTarget, "displayPath">, path: string): boolean {
  return a.displayPath.toLowerCase() === path.toLowerCase();
}
