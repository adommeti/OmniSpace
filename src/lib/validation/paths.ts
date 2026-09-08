import type { TargetKind, VolumeKind } from "@/lib/tauri";

/**
 * Immediate, client-side syntax validation for Windows paths (UX_SPEC §5:
 * "validates syntax immediately"). Reachability, access and mapped-drive
 * classification are the backend's job (`validate_location`); this never
 * touches the filesystem and never asks for credentials.
 */
export type PathErrorCode =
  | "EMPTY"
  | "RELATIVE"
  | "EXTENDED_PREFIX"
  | "INVALID_CHARS"
  | "UNC_INCOMPLETE"
  | "RELATIVE_SEGMENT"
  | "TRAILING_SEPARATOR_CHARS"
  | "TOO_LONG";

export interface ParsedPath {
  /** Normalised display form: `C:\`, `D:\Data`, `\\server\share\folder`. */
  displayPath: string;
  targetKind: Extract<TargetKind, "localVolume" | "localFolder" | "uncPath">;
  driveLetter?: string;
  server?: string;
  share?: string;
  /** e.g. `C$`, `ADMIN$` — allowed, but flagged. */
  administrativeShare: boolean;
  warnings: string[];
}

export type PathValidation =
  { ok: true; value: ParsedPath } | { ok: false; code: PathErrorCode; message: string };

const MAX_PATH_CHARS = 32_000;
// eslint-disable-next-line no-control-regex -- control characters are invalid in Windows names
const INVALID_SEGMENT_CHARS = /[<>:"|?*\u0000-\u001f]/;
const DRIVE_RE = /^([A-Za-z]):(?:[\\/](.*))?$/s;
const UNC_RE = /^[\\/]{2}([^\\/]*)(?:[\\/]+(.*))?$/s;

function fail(code: PathErrorCode, message: string): PathValidation {
  return { ok: false, code, message };
}

/** Split, validate and normalise path segments after the root. */
function normaliseSegments(
  rest: string | undefined,
): { ok: true; segments: string[] } | { ok: false; error: PathValidation } {
  const raw = (rest ?? "").split(/[\\/]+/).filter((s) => s.length > 0);
  for (const segment of raw) {
    if (segment === "." || segment === "..") {
      return {
        ok: false,
        error: fail(
          "RELATIVE_SEGMENT",
          "Relative segments such as '.' or '..' are not allowed. Enter the full path.",
        ),
      };
    }
    if (INVALID_SEGMENT_CHARS.test(segment)) {
      return {
        ok: false,
        error: fail(
          "INVALID_CHARS",
          'Path contains characters Windows does not allow in names: < > : " | ? *',
        ),
      };
    }
    if (/[ .]$/.test(segment)) {
      return {
        ok: false,
        error: fail(
          "TRAILING_SEPARATOR_CHARS",
          "Folder names cannot end with a space or a period on Windows.",
        ),
      };
    }
  }
  return { ok: true, segments: raw };
}

export function parseWindowsPath(input: string): PathValidation {
  const trimmed = input.trim();
  if (trimmed.length === 0) {
    return fail(
      "EMPTY",
      "Enter a drive letter such as D:\\ or a UNC path such as \\\\server\\share.",
    );
  }
  if (trimmed.length > MAX_PATH_CHARS) {
    return fail("TOO_LONG", "That path is longer than Windows allows.");
  }
  if (/^[\\/]{2}[?.][\\/]/.test(trimmed)) {
    return fail(
      "EXTENDED_PREFIX",
      "Enter the plain path without a \\\\?\\ or \\\\.\\ prefix; long-path handling is automatic.",
    );
  }

  const drive = DRIVE_RE.exec(trimmed);
  if (drive) {
    const letter = (drive[1] ?? "").toUpperCase();
    const segments = normaliseSegments(drive[2]);
    if (!segments.ok) return segments.error;
    const isRoot = segments.segments.length === 0;
    return {
      ok: true,
      value: {
        displayPath: isRoot ? `${letter}:\\` : `${letter}:\\${segments.segments.join("\\")}`,
        targetKind: isRoot ? "localVolume" : "localFolder",
        driveLetter: letter,
        administrativeShare: false,
        warnings: [],
      },
    };
  }

  const unc = UNC_RE.exec(trimmed);
  if (unc) {
    const server = unc[1] ?? "";
    const segments = normaliseSegments(unc[2]);
    if (!segments.ok) return segments.error;
    const [share, ...folders] = segments.segments;
    if (server.length === 0 || share === undefined) {
      return fail(
        "UNC_INCOMPLETE",
        "A UNC path needs both a server and a share, for example \\\\server\\share.",
      );
    }
    if (INVALID_SEGMENT_CHARS.test(server) || /\s/.test(server)) {
      return fail("INVALID_CHARS", "The server name contains characters that are not allowed.");
    }
    const administrativeShare = /\$$/.test(share);
    const warnings: string[] = [];
    if (administrativeShare) {
      warnings.push(
        "Administrative shares usually require an administrator token on the remote machine.",
      );
    }
    return {
      ok: true,
      value: {
        displayPath: `\\\\${server}\\${[share, ...folders].join("\\")}`,
        targetKind: "uncPath",
        server,
        share,
        administrativeShare,
        warnings,
      },
    };
  }

  if (/^[A-Za-z]:/.test(trimmed) || /^[\\/]/.test(trimmed)) {
    return fail("RELATIVE", "Enter an absolute path such as D:\\Data or \\\\server\\share.");
  }
  return fail("RELATIVE", "Enter an absolute path such as D:\\Data or \\\\server\\share.");
}

/**
 * `\\server\share` (lowercase) of a UNC path, else `null`. Mirrors
 * `quarantine::share_of`, including the `\\?\UNC\server\share` long-path form.
 */
export function shareOf(path: string): string | null {
  const m = /^(?:\\\\\?\\UNC\\|\\\\(?![?.]))([^\\]+)\\([^\\]+)/.exec(path);
  return m ? `\\\\${m[1]}\\${m[2]}`.toLowerCase() : null;
}

/**
 * Mirrors `fsops::is_same_or_inside` for the Windows-form paths the mock
 * sees: case-insensitive, `/` and `\` equivalent, component-wise prefix.
 */
export function isSameOrInside(ancestor: string, descendant: string): boolean {
  const norm = (p: string) => p.toLowerCase().replace(/\//g, "\\").replace(/\\+$/, "");
  const a = norm(ancestor);
  const d = norm(descendant);
  return d === a || d.startsWith(`${a}\\`);
}

export type RecycleBin = "present" | "absent" | "unknown";

/**
 * Where a Recycle Bin can exist, decided from the path shape plus one
 * drive-type answer. Mirrors `recycle::recycle_bin_for`
 * (src-tauri/src/operations/recycle.rs).
 */
export function recycleBinFor(path: string, driveKind: (letter: string) => VolumeKind): RecycleBin {
  const extended = path.startsWith("\\\\?\\");
  const stripped = extended ? path.slice(4) : path;
  if (stripped.startsWith("\\\\") || stripped.startsWith("UNC\\")) return "absent";
  const letter = /^([A-Za-z]):/.exec(stripped)?.[1];
  if (letter === undefined) return extended ? "absent" : "unknown";
  const kind = driveKind(letter.toUpperCase());
  return kind === "fixed" || kind === "removable" ? "present" : "absent";
}

/** Validate a single exclusion pattern (path prefix or glob). */
export function validateExclusion(pattern: string): string | null {
  const trimmed = pattern.trim();
  if (trimmed.length === 0) return "Exclusion cannot be empty.";
  // eslint-disable-next-line no-control-regex -- control characters are invalid in Windows names
  if (/[<>"|\u0000-\u001f]/.test(trimmed)) {
    return 'Exclusion contains characters Windows does not allow: < > " |';
  }
  return null;
}

/** Parse a newline-separated exclusions textarea into trimmed unique entries. */
export function parseExclusions(text: string): { values: string[]; errors: string[] } {
  const values: string[] = [];
  const errors: string[] = [];
  for (const line of text.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (trimmed.length === 0) continue;
    const error = validateExclusion(trimmed);
    if (error) errors.push(`${trimmed}: ${error}`);
    else if (!values.includes(trimmed)) values.push(trimmed);
  }
  return { values, errors };
}
