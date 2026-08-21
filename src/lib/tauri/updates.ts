import { check, type Update } from "@tauri-apps/plugin-updater";

import { toAppError } from "./errors";
import { isBackendAvailable } from "./invoke";

/**
 * The update seam. Like every other Tauri surface, feature code reaches it
 * through this module rather than importing the plugin directly.
 *
 * Two verbs are exposed and no more: ask whether a newer version exists, and
 * install one the user has agreed to. The capability file grants exactly those
 * two permissions, so the separate `download` and `install` halves are not
 * reachable from the window even if something here tried to call them.
 */

/** What the Settings page needs to render, without leaking the plugin's type. */
export interface AvailableUpdate {
  readonly version: string;
  readonly currentVersion: string;
  readonly notes?: string;
  readonly publishedAt?: string;
}

/** Progress of an install, in bytes. `total` is absent if the server omits it. */
export interface UpdateProgress {
  readonly downloaded: number;
  readonly total?: number;
}

let pending: Update | undefined;

function describe(update: Update): AvailableUpdate {
  return {
    version: update.version,
    currentVersion: update.currentVersion,
    notes: update.body ?? undefined,
    publishedAt: update.date ?? undefined,
  };
}

/**
 * Look for a newer release. Resolves to `null` when the application is already
 * current, and when there is no Tauri runtime at all — a browser preview has
 * nothing to update, and surfacing an error there would be noise rather than
 * information.
 */
export async function checkForUpdate(): Promise<AvailableUpdate | null> {
  if (!isBackendAvailable()) return null;
  // Each check registers a resource on the Rust side. Dropping the reference
  // without closing it leaks the handle for the life of the window, and a
  // settings page is somewhere people press a button repeatedly.
  await release();
  try {
    const update = await check();
    pending = update ?? undefined;
    return update ? describe(update) : null;
  } catch (raw) {
    await release();
    throw toAppError(raw);
  }
}

async function release(): Promise<void> {
  const held = pending;
  pending = undefined;
  if (!held) return;
  try {
    await held.close();
  } catch {
    // A handle that is already gone is the state we wanted.
  }
}

/**
 * Download and install the update found by the last {@link checkForUpdate}.
 *
 * The installer runs in `passive` mode, so Windows still shows its elevation
 * prompt — a per-machine install cannot be applied without one. On success the
 * application must be restarted for the new version to run; this function does
 * not restart it, because the user may be part-way through a scan.
 */
export async function installUpdate(
  onProgress?: (progress: UpdateProgress) => void,
): Promise<void> {
  const update = pending;
  if (!update) {
    throw toAppError(new Error("No update has been found to install."));
  }
  let downloaded = 0;
  let total: number | undefined;
  try {
    // On Windows the installer terminates this process, so this call does not
    // return and nothing below it runs. It does return on other platforms.
    await update.downloadAndInstall((event) => {
      if (event.event === "Started") {
        total = event.data.contentLength;
        downloaded = 0;
      } else if (event.event === "Progress") {
        downloaded += event.data.chunkLength;
      }
      onProgress?.({ downloaded, total });
    });
  } catch (raw) {
    throw toAppError(raw);
  } finally {
    // Consumed either way: an update that installed must not be installable a
    // second time from the same handle.
    await release();
  }
}
