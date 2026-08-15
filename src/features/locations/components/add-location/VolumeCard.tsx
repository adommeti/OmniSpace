import { HardDrive, Network, Usb } from "lucide-react";
import { useId } from "react";

import { StatusBadge } from "@/components/status-badge";
import { Checkbox } from "@/components/ui/checkbox";
import { formatBytes } from "@/lib/formatting/bytes";
import type { VolumeInfo } from "@/lib/tauri";
import { cn } from "@/lib/utils";

interface VolumeCardProps {
  volume: VolumeInfo;
  checked: boolean;
  onCheckedChange: (checked: boolean) => void;
}

const ICONS = {
  fixed: HardDrive,
  removable: Usb,
  mapped: Network,
  optical: HardDrive,
  unknown: HardDrive,
};

/** Compact selectable drive card (UX_SPEC §5 "detected local drives as compact cards"). */
export function VolumeCard({ volume, checked, onCheckedChange }: VolumeCardProps) {
  const id = useId();
  const Icon = ICONS[volume.kind];
  const disabled = !volume.ready;
  const title = `${volume.driveLetter}:${volume.label ? ` ${volume.label}` : ""}`;
  return (
    <label
      htmlFor={id}
      className={cn(
        "bg-card has-[[data-state=checked]]:border-primary has-[[data-state=checked]]:ring-primary/20 flex cursor-pointer items-start gap-2.5 rounded-lg border p-2.5 transition-colors has-[[data-state=checked]]:ring-2",
        disabled && "cursor-not-allowed opacity-60",
      )}
    >
      <Checkbox
        id={id}
        checked={checked}
        disabled={disabled}
        onCheckedChange={(v) => onCheckedChange(v === true)}
        aria-label={`Select ${title}`}
        className="mt-0.5"
      />
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-1.5">
          <Icon className="text-muted-foreground size-3.5 shrink-0" aria-hidden="true" />
          <span className="truncate text-sm font-medium">{title}</span>
        </div>
        {volume.remotePath && (
          <div
            className="text-muted-foreground truncate font-mono text-[11px]"
            title={volume.remotePath}
          >
            {volume.remotePath}
          </div>
        )}
        <div className="text-muted-foreground mt-1 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[11px]">
          {volume.ready ? (
            <>
              {volume.filesystem && <span>{volume.filesystem}</span>}
              <span className="tabular-nums">
                {formatBytes(volume.freeBytes, 0)} free of {formatBytes(volume.capacityBytes, 0)}
              </span>
            </>
          ) : (
            <StatusBadge tone="neutral">
              {volume.kind === "mapped" ? "Disconnected" : "No media"}
            </StatusBadge>
          )}
        </div>
      </div>
    </label>
  );
}
