import { isBackendAvailable } from "@/lib/tauri";

import { createMockBackend } from "./mock";
import { createTauriBackend } from "./tauri";
import type { OmniSpaceBackend } from "./types";

let defaultBackend: OmniSpaceBackend | undefined;

/**
 * Which backend the app talks to. The Rust handlers for locations/scans/
 * settings arrive with the Windows scanner phase, so the mock is the default
 * everywhere until then; set `VITE_OMNISPACE_BACKEND=tauri` to opt in early.
 */
export function resolveDefaultBackend(): OmniSpaceBackend {
  if (defaultBackend) return defaultBackend;
  const wantTauri = import.meta.env.VITE_OMNISPACE_BACKEND === "tauri" && isBackendAvailable();
  defaultBackend = wantTauri ? createTauriBackend() : createMockBackend();
  return defaultBackend;
}
