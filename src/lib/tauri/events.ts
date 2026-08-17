import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/**
 * Typed event channel wrapper. Event names follow ARCHITECTURE.md §21, e.g.
 * `scan://progress/{scanId}`. Concrete channels are added per phase.
 *
 * Phase 11 adds `importExport://progress` (throttled) and
 * `importExport://state` (unthrottled, every phase transition); both carry an
 * `ImportExportProgress` payload (`dto/importExport.ts`), mirroring how
 * `operations://progress`/`operations://state` share one payload shape.
 */
export type EventName = `${string}://${string}`;

export async function subscribe<TPayload>(
  name: EventName,
  handler: (payload: TPayload) => void,
): Promise<UnlistenFn> {
  return listen<TPayload>(name, (event) => handler(event.payload));
}
