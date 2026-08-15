import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/**
 * Typed event channel wrapper. Event names follow ARCHITECTURE.md §21, e.g.
 * `scan://progress/{scanId}`. Concrete channels are added per phase.
 */
export type EventName = `${string}://${string}`;

export async function subscribe<TPayload>(
  name: EventName,
  handler: (payload: TPayload) => void,
): Promise<UnlistenFn> {
  return listen<TPayload>(name, (event) => handler(event.payload));
}
