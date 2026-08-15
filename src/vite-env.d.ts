/// <reference types="vite/client" />

interface ImportMetaEnv {
  /** `tauri` opts into the real IPC backend before its Rust handlers exist. */
  readonly VITE_OMNISPACE_BACKEND?: "tauri" | "mock";
}

interface ImportMeta {
  readonly env: ImportMetaEnv;
}
