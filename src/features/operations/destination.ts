import type { DestinationPickKind, OperationKindId } from "@/lib/tauri";

/** Fallback archive name when the selection has no single name to borrow. */
export const DEFAULT_ARCHIVE_NAME = "selection.zip";

/** Default accessible names for `DestinationPickerButton`; the visible label is "Edit…" for both. */
export const PICKER_BUTTON_NAMES: Record<DestinationPickKind, string> = {
  folder: "Edit destination folder",
  archive: "Edit archive file",
};

const TRAILING_SEPARATORS = /[\\/]+$/;
const ZIP_SUFFIX = /\.zip$/i;

/**
 * Which native dialog a prompt gets. Rename asks for a name, not a path, and
 * gets none; recycle and permanent delete never open a prompt at all.
 */
export function pickerKindFor(kind: OperationKindId): DestinationPickKind | null {
  switch (kind) {
    case "copy":
    case "move":
    case "quarantine":
      return "folder";
    case "archiveZip":
      return "archive";
    default:
      return null;
  }
}

function baseName(path: string): string {
  const trimmed = path.replace(TRAILING_SEPARATORS, "");
  const cut = Math.max(trimmed.lastIndexOf("\\"), trimmed.lastIndexOf("/"));
  return cut === -1 ? trimmed : trimmed.slice(cut + 1);
}

/**
 * `<selection>.zip`: a single item is named after itself without its
 * extension; anything else is `selection.zip`. `contextPath` is the first
 * selected row's display path, as `SelectionOperations` already receives it.
 */
export function archiveFileName(contextPath: string | undefined, count: number): string {
  if (count !== 1 || !contextPath) return DEFAULT_ARCHIVE_NAME;
  const name = baseName(contextPath);
  const dot = name.lastIndexOf(".");
  const stem = dot > 0 ? name.slice(0, dot) : name;
  return stem === "" ? DEFAULT_ARCHIVE_NAME : `${stem}.zip`;
}

/**
 * Where the picker opens. The typed value wins, then the prefilled default,
 * then nothing -- the Rust `start_dir` chain checks existence and falls back
 * to the Settings default and the OS default, so nothing here touches the
 * filesystem. For the save dialog the file name rides along so the dialog
 * can show it; a value that already names a `.zip` is sent as is.
 */
export function pickerStartIn(
  kind: DestinationPickKind,
  fieldValue: string,
  prefilled: string,
  archiveName: string = DEFAULT_ARCHIVE_NAME,
): string | null {
  const base = fieldValue.trim() || prefilled.trim();
  if (kind === "folder") return base === "" ? null : base;
  if (base === "") return archiveName;
  if (ZIP_SUFFIX.test(base)) return base;
  const separator = base.includes("\\") ? "\\" : "/";
  return `${base.replace(TRAILING_SEPARATORS, "")}${separator}${archiveName}`;
}
