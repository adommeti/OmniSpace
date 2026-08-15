import type { ScanSummary } from "@/lib/tauri";

/** Progress value or null (indeterminate) when the total is unknown. */
export function scanProgressPercent(scan: ScanSummary): number | null {
  if (!scan.progress || !scan.estimatedObjects) return null;
  const seen = scan.progress.filesSeen + scan.progress.foldersSeen;
  return Math.min(99, (seen / scan.estimatedObjects) * 100);
}
