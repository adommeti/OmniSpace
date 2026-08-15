/** Mirrors `AppInfo` in `src-tauri/src/diagnostics/mod.rs`. */
export interface AppInfo {
  name: string;
  version: string;
  platform: "windows" | "macos" | "linux" | "other";
  debugBuild: boolean;
  /** Set only when running on a supported production platform (Windows). */
  scannerAvailable: boolean;
}
