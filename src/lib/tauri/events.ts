import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";

/**
 * Typed event channel wrapper. Event names follow ARCHITECTURE.md §21, e.g.
 * `scan://progress/{scanId}`. Concrete channels are added per phase.
 *
 * Phase 11 adds `importExport://progress` (throttled) and
 * `importExport://state` (unthrottled, every phase transition); both carry an
 * `ImportExportProgress` payload (`dto/importExport.ts`), mirroring how
 * `operations://progress`/`operations://state` share one payload shape.
 *
 * A native OS file drag/drop over the main window is a different kind of
 * channel: it isn't one we emit, it's Tauri's own `tauri://drag-*` events
 * (`subscribeFileDrop` below), reached through `Webview.onDragDropEvent`
 * rather than `subscribe`.
 */
export type EventName = `${string}://${string}`;

export async function subscribe<TPayload>(
  name: EventName,
  handler: (payload: TPayload) => void,
): Promise<UnlistenFn> {
  return listen<TPayload>(name, (event) => handler(event.payload));
}

/**
 * Native OS file drag over the main window (Tauri `tauri://drag-*`). Paths
 * are untrusted — the backend re-validates them before anything is imported
 * (CLAUDE.md invariant 10). The drop position is deliberately dropped from
 * the DTO: it arrives in physical pixels and the dialog that consumes this
 * is modal, so no hit-testing is needed.
 */
export type FileDropEvent =
  | { type: "enter"; paths: string[] }
  | { type: "over" }
  | { type: "drop"; paths: string[] }
  | { type: "leave" };

export async function subscribeFileDrop(
  handler: (event: FileDropEvent) => void,
): Promise<UnlistenFn> {
  return getCurrentWebview().onDragDropEvent((event) => {
    const payload = event.payload;
    if (payload.type === "enter" || payload.type === "drop") {
      handler({ type: payload.type, paths: payload.paths });
    } else {
      handler({ type: payload.type });
    }
  });
}
