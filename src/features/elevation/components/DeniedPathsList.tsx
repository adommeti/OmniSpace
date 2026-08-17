import type { ElevationDeniedPath } from "@/lib/tauri";

/**
 * The paths elevation would go back for. Shown before the prompt rather than
 * after it, so "what am I authorising this for?" has an answer on screen.
 */
export function DeniedPathsList({
  paths,
  total,
}: {
  paths: ElevationDeniedPath[];
  /** How many the scan recorded, when more exist than are listed here. */
  total?: number;
}) {
  if (paths.length === 0) return null;
  const more = total !== undefined && total > paths.length ? total - paths.length : 0;

  return (
    <div className="flex flex-col gap-1">
      <p className="text-muted-foreground text-xs">Folders the current account could not read:</p>
      <ul className="flex flex-col gap-0.5">
        {paths.map((p) => (
          <li key={p.path} className="flex items-baseline gap-2 text-[11px]">
            <span className="font-mono break-all" title={p.path}>
              {p.path}
            </span>
            <span className="text-muted-foreground shrink-0 tabular-nums">
              {p.osCode === null ? p.message : `Win32 ${p.osCode} · ${p.message}`}
            </span>
          </li>
        ))}
      </ul>
      {more > 0 && (
        <p className="text-muted-foreground text-[11px]">
          and {more} more recorded with the scan errors.
        </p>
      )}
    </div>
  );
}
