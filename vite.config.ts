/// <reference types="vitest/config" />
import { fileURLToPath, URL } from "node:url";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

const host = process.env.TAURI_DEV_HOST;

// https://vite.dev/config/
export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: {
      "@": fileURLToPath(new URL("./src", import.meta.url)),
    },
  },
  // Vite options tailored for Tauri development and only applied in `tauri dev` or `tauri build`
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1421,
        }
      : undefined,
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
  build: {
    target: "es2022",
    sourcemap: false,
  },
  test: {
    globals: true,
    environment: "jsdom",
    setupFiles: ["./src/test/setup.ts"],
    // Every test file is a jsdom + React process, and vitest's default is one
    // worker per core (cores - 1). Measured on an 18-core machine under the
    // same background load, same 260 tests:
    //   17 workers: 14.9s wall, 80.9s of test CPU, 9 tests over 2s
    //    8 workers: 13.4s wall, 46.2s of test CPU, 1 test over 2s
    //    4 workers: 17.9s wall, 29.5s of test CPU, 0 tests over 2s
    // Full parallelism was not buying wall time; it was doubling CPU through
    // contention and inflating single tests 3-5x past their isolated cost,
    // which is what tripped the wall-clock timeout on loaded runners. Half the
    // cores keeps the wall time and takes most of the inflation away; a
    // fraction so a small CI runner gets the same ratio, not a fixed count.
    maxWorkers: "50%",
    // Wall-clock limit, kept above the 5s default for the self-hosted Linux
    // runner, which has measured an order of magnitude slower than a developer
    // machine on the same suite. The heaviest single test now costs 1.4s in
    // isolation; 15s still fails a genuine hang promptly.
    testTimeout: 15_000,
    include: ["src/**/*.{test,spec}.{ts,tsx}"],
    coverage: {
      provider: "v8",
      reporter: ["text", "lcov"],
      include: ["src/**/*.{ts,tsx}"],
      exclude: ["src/test/**", "src/**/*.d.ts", "src/main.tsx"],
    },
  },
});
