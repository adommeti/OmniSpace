import { HardDrive, Network, Pin, PinOff, Play, Trash2 } from "lucide-react";
import { useState } from "react";

import { ConfirmDialog } from "@/components/confirm-dialog";
import { StatusBadge } from "@/components/status-badge";
import { Button } from "@/components/ui/button";
import { formatRelative } from "@/lib/formatting/date";
import { SCAN_PROFILE_DESCRIPTORS } from "@/lib/scan-profiles";
import { ACCESS_BADGE } from "@/lib/scan-state";
import type { SavedLocation } from "@/lib/tauri";

interface SavedLocationsListProps {
  locations: readonly SavedLocation[];
  now?: Date;
  onScan: (location: SavedLocation) => void;
  onTogglePin?: (location: SavedLocation) => void;
  onRemove?: (location: SavedLocation) => void;
}

export function SavedLocationsList({
  locations,
  now,
  onScan,
  onTogglePin,
  onRemove,
}: SavedLocationsListProps) {
  const [removing, setRemoving] = useState<SavedLocation | null>(null);
  const sorted = [...locations].sort((a, b) => Number(b.pinned) - Number(a.pinned));
  return (
    <>
      <ul className="divide-y rounded-lg border">
        {sorted.map((loc) => {
          const isNetwork = loc.targetKind === "uncPath" || loc.targetKind === "mappedDrive";
          const Icon = isNetwork ? Network : HardDrive;
          const access = ACCESS_BADGE[loc.access];
          return (
            <li key={loc.locationId} className="flex items-center gap-3 px-3 py-2">
              <Icon className="text-muted-foreground size-4 shrink-0" aria-hidden="true" />
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-1.5">
                  <span className="truncate text-sm font-medium">{loc.displayName}</span>
                  {loc.pinned && (
                    <Pin className="text-muted-foreground size-3 shrink-0" aria-label="Pinned" />
                  )}
                </div>
                <div
                  className="text-muted-foreground truncate font-mono text-[11px]"
                  title={loc.displayPath}
                >
                  {loc.displayPath}
                </div>
              </div>
              <div className="text-muted-foreground hidden shrink-0 text-xs md:block">
                {SCAN_PROFILE_DESCRIPTORS[loc.defaultProfile].label}
                {" · "}
                {loc.lastScannedAt
                  ? `Scanned ${formatRelative(loc.lastScannedAt, now)}`
                  : "Never scanned"}
              </div>
              <StatusBadge tone={access.tone}>{access.label}</StatusBadge>
              {onTogglePin && (
                <Button
                  variant="ghost"
                  size="icon"
                  className="size-8"
                  onClick={() => onTogglePin(loc)}
                  aria-label={loc.pinned ? `Unpin ${loc.displayName}` : `Pin ${loc.displayName}`}
                  aria-pressed={loc.pinned}
                >
                  {loc.pinned ? <PinOff aria-hidden="true" /> : <Pin aria-hidden="true" />}
                </Button>
              )}
              {onRemove && (
                <Button
                  variant="ghost"
                  size="icon"
                  className="size-8"
                  onClick={() => setRemoving(loc)}
                  aria-label={`Remove ${loc.displayName}`}
                >
                  <Trash2 aria-hidden="true" />
                </Button>
              )}
              <Button
                variant="ghost"
                size="sm"
                onClick={() => onScan(loc)}
                disabled={loc.access === "unavailable"}
                aria-label={`Scan ${loc.displayName}`}
              >
                <Play aria-hidden="true" /> Scan
              </Button>
            </li>
          );
        })}
      </ul>
      <ConfirmDialog
        open={removing !== null}
        onOpenChange={(open) => !open && setRemoving(null)}
        title="Remove saved location?"
        description={
          removing
            ? `${removing.displayName} (${removing.displayPath}) is removed from your saved list. Existing scans are kept.`
            : undefined
        }
        confirmLabel="Remove"
        cancelLabel="Keep"
        onConfirm={() => {
          if (removing) onRemove?.(removing);
          setRemoving(null);
        }}
      />
    </>
  );
}
