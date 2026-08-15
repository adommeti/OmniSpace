import type { AppError } from "../errors";
import type { ScanProfileId, TargetKind } from "./scans";

/** Access state of a location as last observed by the backend. */
export type LocationAccess = "available" | "unavailable" | "denied" | "unknown";

/** Saved location DTO (PRD FR-103). Mirrors the catalog `saved_locations` row. */
export interface SavedLocation {
  locationId: string;
  displayName: string;
  displayPath: string;
  targetKind: TargetKind;
  pinned: boolean;
  defaultProfile: ScanProfileId;
  defaultExclusions: string[];
  /** ISO-8601 of the last completed scan, if any. */
  lastScannedAt?: string;
  /** Last known accessibility; `unknown` until validated. */
  access: LocationAccess;
}

export interface SaveLocationRequest {
  displayPath: string;
  targetKind: TargetKind;
  displayName: string;
  pinned?: boolean;
  defaultProfile?: ScanProfileId;
  defaultExclusions?: string[];
}

export type SavedLocationPatch = Partial<
  Pick<SavedLocation, "displayName" | "pinned" | "defaultProfile" | "defaultExclusions">
>;

export type VolumeKind = "fixed" | "removable" | "mapped" | "optical" | "unknown";

/** A drive letter reported by `list_volumes` (PRD FR-101/FR-102). */
export interface VolumeInfo {
  /** Root path, e.g. `C:\`. */
  rootPath: string;
  driveLetter: string;
  kind: VolumeKind;
  /** Volume label; empty when unset. */
  label: string;
  /** e.g. `NTFS`, `exFAT`; unset when not discoverable. */
  filesystem?: string;
  capacityBytes: number | null;
  freeBytes: number | null;
  /** UNC target for mapped drives. */
  remotePath?: string;
  /** False when media is absent or the mapped drive is disconnected. */
  ready: boolean;
}

export interface ValidateLocationRequest {
  path: string;
}

/**
 * Result of `validate_location` (PRD FR-102). Reachability is a best-effort
 * probe using the current Windows identity; no credentials are collected.
 */
export interface LocationValidation {
  /** Path exactly as normalised by the backend (display form, no `\\?\` prefix). */
  displayPath: string;
  targetKind: TargetKind;
  access: LocationAccess;
  filesystem?: string;
  capacityBytes: number | null;
  freeBytes: number | null;
  /** ISO-8601 of the probe. */
  checkedAt: string;
  /** Non-blocking notes (e.g. "administrative share"). */
  warnings: string[];
  /** Present when the path could not be probed. */
  error?: AppError;
}
